import path from 'path'
import fs from 'fs'
import { execFile } from 'child_process'
import { fileURLToPath } from 'url'
import { promisify } from 'util'
import { getHostPorts } from '@/host/runtime'
import {
  createWatcherRequestId,
  type IFileWatcherService,
  type WatcherEventBatch,
  type WatcherStatus,
  type WatchHandle
} from '@/platform/fileWatcher'
import { resolveWindowsLinkedFile } from './windowsLinkedFile'
import { readDirectoryShallow } from './directoryReader'
import { listFileOpenApps, openFileWithApp } from './openInApp'
import { searchWorkspaceFiles } from './workspaceFileSearch'
import {
  createWorkspacePreviewFileUrl,
  createWorkspacePreviewUrl,
  isPathInsideRoot,
  registerWorkspacePreviewFile,
  registerWorkspacePreviewRoot,
  unregisterWorkspacePreviewFile,
  unregisterWorkspacePreviewRoot
} from './workspacePreviewProtocol'
import type {
  WorkspaceServicePort,
  ResolveMarkdownLinkedFileInput,
  WorkspaceFileNode,
  WorkspaceFileOpenApp,
  WorkspaceFilePreview,
  WorkspaceFilePreviewKind,
  WorkspaceGitChangeType,
  WorkspaceGitDiff,
  WorkspaceGitState,
  WorkspaceInvalidationEvent,
  WorkspaceInvalidationKind,
  WorkspaceInvalidationSource,
  WorkspaceWatchStatusEvent,
  WorkspaceLinkedFileResolution
} from '@shared/types/workspace'
import type { WorkspaceEventPublisher, WorkspaceFilePort } from './ports'

const execFileAsync = promisify(execFile)
// Keep non-ASCII file names literal instead of C-style octal escapes.
const GIT_CONFIG_ARGS = ['-c', 'core.quotePath=false']

const TEXT_LIKE_MIME_TYPES = new Set([
  'application/json',
  'application/ld+json',
  'application/javascript',
  'application/typescript',
  'application/xml',
  'application/x-yaml',
  'application/yaml',
  'application/x-sh',
  'application/x-httpd-php'
])

const WATCH_IGNORED_DIRS = [
  'node_modules',
  'dist',
  'build',
  '__pycache__',
  '.venv',
  'venv',
  '.idea',
  '.vscode',
  '.cache',
  'coverage',
  '.next',
  '.nuxt',
  'out',
  '.turbo'
] as const

const WATCH_DEBOUNCE_MS = 120

type WorkspaceWatchRuntime = {
  workspacePath: string
  refCount: number
  contentWatcher: WatchHandle | null
  gitWatcher: WatchHandle | null
  gitWatchKey: string | null
  debounceTimer: NodeJS.Timeout | null
  pendingKind: WorkspaceInvalidationKind | null
  pendingSource: WorkspaceInvalidationSource | null
  disposed: boolean
}

const getInvalidationPriority = (kind: WorkspaceInvalidationKind): number => {
  switch (kind) {
    case 'full':
      return 3
    case 'fs':
      return 2
    case 'git':
      return 1
    default:
      return 0
  }
}

const isSameOrDescendantPath = (targetPath: string, basePath: string): boolean => {
  const relative = path.relative(basePath, targetPath)
  return relative === '' || (!relative.startsWith('..') && !path.isAbsolute(relative))
}

const getGitWatchRoot = (metadataPaths: string[]): string | null => {
  const commonDir = metadataPaths
    .map((metadataPath) => path.dirname(metadataPath))
    .reduce((current, dir) => {
      while (!isSameOrDescendantPath(dir, current) && path.dirname(current) !== current) {
        current = path.dirname(current)
      }
      return current
    })
  return path.dirname(commonDir) === commonDir ? null : commonDir
}

export class WorkspaceService implements WorkspaceServicePort {
  private readonly allowedPaths = new Map<string, string>()
  private readonly allowedExactPaths = new Set<string>()
  private readonly fileService: WorkspaceFilePort
  private readonly watcherService: IFileWatcherService
  private readonly watchRuntimes = new Map<string, WorkspaceWatchRuntime>()

  constructor(
    fileService: WorkspaceFilePort,
    watcherService: IFileWatcherService,
    private readonly events: WorkspaceEventPublisher
  ) {
    this.fileService = fileService
    this.watcherService = watcherService
  }

  async registerWorkspace(workspacePath: string): Promise<void> {
    const normalized = path.resolve(workspacePath)
    if (this.allowedPaths.has(normalized)) return
    const root = this.normalizePathForAccess(normalized)
    this.allowedPaths.set(normalized, root)
    registerWorkspacePreviewRoot(root)
  }

  async unregisterWorkspace(workspacePath: string): Promise<void> {
    const normalized = path.resolve(workspacePath)
    const root = this.allowedPaths.get(normalized)
    this.allowedPaths.delete(normalized)
    if (root && !Array.from(this.allowedPaths.values()).includes(root))
      unregisterWorkspacePreviewRoot(root)
  }

  async watchWorkspace(workspacePath: string): Promise<void> {
    const normalized = path.resolve(workspacePath)
    if (!this.isPathAllowed(normalized)) {
      console.warn(`[Workspace] Blocked watch attempt for unauthorized path: ${workspacePath}`)
      return
    }

    const existing = this.watchRuntimes.get(normalized)
    if (existing) {
      existing.refCount += 1
      return
    }

    const runtime: WorkspaceWatchRuntime = {
      workspacePath: normalized,
      refCount: 1,
      contentWatcher: null,
      gitWatcher: null,
      gitWatchKey: null,
      debounceTimer: null,
      pendingKind: null,
      pendingSource: null,
      disposed: false
    }

    this.watchRuntimes.set(normalized, runtime)
    try {
      runtime.contentWatcher = await this.createContentWatcher(normalized)
      if (runtime.disposed || this.watchRuntimes.get(normalized) !== runtime) {
        await runtime.contentWatcher.close()
        runtime.contentWatcher = null
        return
      }
      await this.refreshGitWatcher(runtime)
    } catch (error) {
      this.watchRuntimes.delete(normalized)
      await this.disposeRuntime(runtime)
      throw error
    }
  }

  async unwatchWorkspace(workspacePath: string): Promise<void> {
    const normalized = path.resolve(workspacePath)
    const runtime = this.watchRuntimes.get(normalized)
    if (!runtime) {
      return
    }

    runtime.refCount -= 1
    if (runtime.refCount > 0) {
      return
    }

    this.watchRuntimes.delete(normalized)
    await this.disposeRuntime(runtime)
  }

  async destroy(): Promise<void> {
    const runtimes = Array.from(this.watchRuntimes.values())
    this.watchRuntimes.clear()
    await Promise.allSettled(runtimes.map((runtime) => this.disposeRuntime(runtime)))

    for (const root of this.allowedPaths.values()) unregisterWorkspacePreviewRoot(root)
    this.allowedPaths.clear()
    for (const exactPath of this.allowedExactPaths) {
      unregisterWorkspacePreviewFile(exactPath)
    }
    this.allowedExactPaths.clear()
  }

  private async createContentWatcher(workspacePath: string): Promise<WatchHandle> {
    return await this.watcherService.watch(
      {
        id: createWatcherRequestId('content', 'workspace-content', workspacePath),
        rootPath: workspacePath,
        hostKind: 'content',
        purpose: 'workspace-content',
        recursive: true,
        excludes: this.createContentWatchExcludes(),
        fallbackMode: 'snapshot-polling'
      },
      (batch) => this.handleContentWatchBatch(workspacePath, batch),
      (status) => this.emitWatchStatus(workspacePath, status)
    )
  }

  private handleContentWatchBatch(workspacePath: string, batch: WatcherEventBatch): void {
    const runtime = this.watchRuntimes.get(workspacePath)
    if (!runtime || runtime.disposed) {
      return
    }

    const source = this.getInvalidationSourceForBatch(batch)
    let shouldInvalidateFs = false

    for (const event of batch.events) {
      if (event.type === 'overflow' || event.type === 'root-deleted') {
        void this.refreshGitWatcher(runtime).catch((error) => {
          console.warn('[Workspace] Failed to refresh git watcher', {
            workspacePath: runtime.workspacePath,
            error
          })
        })
        this.scheduleInvalidation(runtime, 'full', source)
        return
      }

      if (this.shouldIgnoreContentWatchPath(event.path)) {
        continue
      }

      if (this.isGitDirectoryEvent(event.path)) {
        void this.refreshGitWatcher(runtime).catch((error) => {
          console.warn('[Workspace] Failed to refresh git watcher', {
            workspacePath: runtime.workspacePath,
            error
          })
        })
        this.scheduleInvalidation(runtime, 'full', source)
        return
      }

      shouldInvalidateFs = true
    }

    if (shouldInvalidateFs) {
      this.scheduleInvalidation(runtime, 'fs', source)
    }
  }

  private createContentWatchExcludes(): string[] {
    return ['**/.git/**/*', ...WATCH_IGNORED_DIRS.map((segment) => `**/${segment}/**`)]
  }

  private shouldIgnoreContentWatchPath(watchPath: string): boolean {
    const normalizedPath = path.normalize(watchPath)
    if (normalizedPath.includes(`${path.sep}.git${path.sep}`)) {
      return true
    }

    const baseName = path.basename(normalizedPath)
    if (WATCH_IGNORED_DIRS.includes(baseName as (typeof WATCH_IGNORED_DIRS)[number])) {
      return true
    }

    return WATCH_IGNORED_DIRS.some((segment) =>
      normalizedPath.includes(`${path.sep}${segment}${path.sep}`)
    )
  }

  private isGitDirectoryEvent(targetPath: string): boolean {
    return path.basename(path.normalize(targetPath)) === '.git'
  }

  private scheduleInvalidation(
    runtime: WorkspaceWatchRuntime,
    kind: WorkspaceInvalidationKind,
    source: WorkspaceInvalidationSource
  ): void {
    if (runtime.disposed) {
      return
    }

    if (
      !runtime.pendingKind ||
      getInvalidationPriority(kind) >= getInvalidationPriority(runtime.pendingKind)
    ) {
      runtime.pendingKind = kind
      runtime.pendingSource = source
    }

    if (runtime.debounceTimer) {
      clearTimeout(runtime.debounceTimer)
    }

    runtime.debounceTimer = setTimeout(() => {
      runtime.debounceTimer = null

      const currentRuntime = this.watchRuntimes.get(runtime.workspacePath)
      if (!currentRuntime || currentRuntime !== runtime || runtime.disposed) {
        return
      }

      const payload: WorkspaceInvalidationEvent = {
        workspacePath: runtime.workspacePath,
        kind: runtime.pendingKind ?? kind,
        source: runtime.pendingSource ?? source,
        version: Date.now()
      }
      runtime.pendingKind = null
      runtime.pendingSource = null
      this.emitInvalidation(payload)
    }, WATCH_DEBOUNCE_MS)
  }

  private emitInvalidation(payload: WorkspaceInvalidationEvent): void {
    this.events.publishInvalidated(payload)
  }

  private emitWatchStatus(workspacePath: string, status: WatcherStatus): void {
    const payload: WorkspaceWatchStatusEvent = {
      workspacePath,
      health: status.health,
      mode: status.mode,
      reason: status.reason,
      message: status.message,
      version: status.version
    }
    this.events.publishWatchStatusChanged(payload)
  }

  private getInvalidationSourceForBatch(batch: WatcherEventBatch): WorkspaceInvalidationSource {
    return batch.mode === 'native' ? 'watcher' : 'fallback'
  }

  private async refreshGitWatcher(runtime: WorkspaceWatchRuntime): Promise<void> {
    const metadata = await this.resolveGitWatchMetadata(runtime.workspacePath)

    if (runtime.disposed || this.watchRuntimes.get(runtime.workspacePath) !== runtime) {
      return
    }

    const nextWatchKey = metadata ? `${metadata.watchRoot}\0${metadata.paths.join('\0')}` : null
    if (runtime.gitWatchKey === nextWatchKey) {
      return
    }

    const previousWatcher = runtime.gitWatcher
    runtime.gitWatcher = null
    runtime.gitWatchKey = nextWatchKey

    if (previousWatcher) {
      await previousWatcher.close()
    }

    if (!metadata) {
      return
    }

    const gitWatcher = await this.watcherService.watch(
      {
        id: createWatcherRequestId(
          'git',
          'workspace-git',
          `${runtime.workspacePath}:${nextWatchKey}`
        ),
        rootPath: metadata.watchRoot,
        hostKind: 'git',
        purpose: 'workspace-git',
        recursive: true,
        includes: metadata.paths,
        fallbackMode: 'git-metadata-polling'
      },
      (batch) => {
        const currentRuntime = this.watchRuntimes.get(runtime.workspacePath)
        if (!currentRuntime || currentRuntime !== runtime || runtime.disposed) {
          return
        }

        const source = this.getInvalidationSourceForBatch(batch)
        const kind = batch.events.some(
          (event) => event.type === 'overflow' || event.type === 'root-deleted'
        )
          ? 'full'
          : 'git'
        this.scheduleInvalidation(runtime, kind, source)
      },
      (status) => this.emitWatchStatus(runtime.workspacePath, status)
    )

    if (runtime.disposed || this.watchRuntimes.get(runtime.workspacePath) !== runtime) {
      await gitWatcher.close()
      return
    }

    runtime.gitWatcher = gitWatcher
  }

  private async resolveGitWatchMetadata(
    workspacePath: string
  ): Promise<{ repoRoot: string; watchRoot: string; paths: string[] } | null> {
    const repoRoot = await this.resolveGitWorkspace(workspacePath)
    if (!repoRoot) {
      return null
    }

    const [headPath, indexPath, packedRefsPath, refsPath] = await Promise.all([
      this.resolveGitPath(workspacePath, 'HEAD'),
      this.resolveGitPath(workspacePath, 'index'),
      this.resolveGitPath(workspacePath, 'packed-refs'),
      this.resolveGitPath(workspacePath, 'refs')
    ])

    const lockPaths = [headPath, indexPath, packedRefsPath]
      .filter((value): value is string => typeof value === 'string')
      .map((value) => `${value}.lock`)
    const paths = Array.from(
      new Set(
        [headPath, indexPath, packedRefsPath, refsPath, ...lockPaths].filter(
          (value): value is string => typeof value === 'string'
        )
      )
    )
    if (paths.length === 0) {
      return null
    }

    return { repoRoot, watchRoot: getGitWatchRoot(paths) ?? repoRoot, paths }
  }

  private async resolveGitPath(workspacePath: string, key: string): Promise<string | null> {
    try {
      const value = await this.runGitCommand(workspacePath, ['rev-parse', '--git-path', key])
      const resolved = value?.split(/\r?\n/)[0]?.trim()
      if (!resolved) {
        return null
      }

      return path.isAbsolute(resolved)
        ? path.normalize(resolved)
        : path.normalize(path.resolve(workspacePath, resolved))
    } catch {
      return null
    }
  }

  private async disposeRuntime(runtime: WorkspaceWatchRuntime): Promise<void> {
    runtime.disposed = true

    if (runtime.debounceTimer) {
      clearTimeout(runtime.debounceTimer)
      runtime.debounceTimer = null
    }

    const closures: Array<Promise<void>> = []
    if (runtime.contentWatcher) {
      closures.push(runtime.contentWatcher.close())
      runtime.contentWatcher = null
    }
    if (runtime.gitWatcher) {
      closures.push(runtime.gitWatcher.close())
      runtime.gitWatcher = null
    }

    await Promise.allSettled(closures)
  }

  private isPathAllowed(targetPath: string): boolean {
    const normalizedTarget = this.normalizePathForAccess(targetPath)
    return (
      this.allowedExactPaths.has(normalizedTarget) ||
      this.getWorkspaceRootForPath(normalizedTarget) !== null
    )
  }

  private resolveAncestorRealpath(targetPath: string): string {
    const resolved = path.resolve(targetPath)
    const missingSegments: string[] = []
    let current = resolved

    while (true) {
      try {
        const realCurrent = fs.realpathSync(current)
        return missingSegments.length > 0
          ? path.normalize(path.join(realCurrent, ...missingSegments))
          : path.normalize(realCurrent)
      } catch {
        const parent = path.dirname(current)
        if (parent === current) {
          return path.normalize(resolved)
        }
        missingSegments.unshift(path.basename(current))
        current = parent
      }
    }
  }

  // X28: resolve ancestor directory symlinks (e.g. /tmp -> /private/tmp or an aliased workspace
  // subdir) while preserving the final path entry name so tracked symlinks are diffed as the link
  // itself (mode 120000) rather than dereferenced to their target file.
  private resolvePathPreservingLeaf(targetPath: string): string {
    const resolved = path.resolve(targetPath)
    const parent = path.dirname(resolved)
    if (parent === resolved) {
      return path.normalize(resolved)
    }
    const realParent = this.resolveAncestorRealpath(parent)
    return path.normalize(path.join(realParent, path.basename(resolved)))
  }

  private normalizePathForAccess(targetPath: string): string {
    const resolved = path.resolve(targetPath)
    try {
      return path.normalize(fs.realpathSync(resolved))
    } catch {
      // X27 + X28: when targetPath is a dangling symlink, validate its resolved target path so
      // in-workspace dangling symlinks remain inspectable while escapes outside the workspace
      // stay blocked. When targetPath is a deleted file (or inside a deleted directory), walk
      // up to the nearest existing ancestor so symlinked roots (e.g. /tmp -> /private/tmp)
      // resolve to the canonical workspace root.
      let probe = resolved
      const seen = new Set<string>()
      for (let hops = 0; hops < 8; hops += 1) {
        if (seen.has(probe)) break
        seen.add(probe)
        try {
          const stat = fs.lstatSync(probe)
          if (!stat.isSymbolicLink()) {
            break
          }
          const rawTarget = fs.readlinkSync(probe)
          const nextProbe = path.resolve(path.dirname(probe), rawTarget)
          try {
            return path.normalize(fs.realpathSync(nextProbe))
          } catch {
            probe = nextProbe
            continue
          }
        } catch {
          break
        }
      }
      return this.resolveAncestorRealpath(probe)
    }
  }

  private getWorkspaceRootForPath(resolvedPath: string): string | null {
    for (const root of this.allowedPaths.values()) {
      if (isPathInsideRoot(root, resolvedPath)) return root
    }
    return null
  }

  private resolveLinkedFilePath(candidatePath: string): string | null {
    try {
      const resolved =
        process.platform === 'win32'
          ? resolveWindowsLinkedFile(candidatePath, [
              ...this.allowedPaths.keys(),
              ...this.allowedPaths.values()
            ])
          : fs.realpathSync(candidatePath)
      return resolved && fs.statSync(resolved).isFile() ? resolved : null
    } catch {
      return null
    }
  }

  private resolveCanonicalPath(targetPath: string): string {
    return this.resolveAncestorRealpath(targetPath)
  }

  private resolveDisplayRepoRoot(workspacePath: string, repoRoot: string): string {
    const resolvedWorkspace = path.resolve(workspacePath)
    const canonicalWorkspace = this.resolveCanonicalPath(resolvedWorkspace)
    const canonicalRepoRoot = this.resolveCanonicalPath(repoRoot)

    if (canonicalWorkspace === canonicalRepoRoot) {
      return resolvedWorkspace
    }

    if (isPathInsideRoot(canonicalRepoRoot, canonicalWorkspace)) {
      const relativeSubdir = path.relative(canonicalRepoRoot, canonicalWorkspace)
      const suffix = `${path.sep}${relativeSubdir}`
      if (relativeSubdir && resolvedWorkspace.endsWith(suffix)) {
        return resolvedWorkspace.slice(0, resolvedWorkspace.length - suffix.length)
      }
    }

    return repoRoot
  }

  // X29: map a repo-relative git status entry back into the caller's logical workspace prefix
  // whenever the changed file lies inside the opened workspace (even when the workspace is a
  // differently-named symlink pointing to a repo subdirectory, e.g. nested -> scratch/sub).
  private resolveDisplayChangePath(
    workspacePath: string,
    canonicalRepoRoot: string,
    displayRepoRoot: string,
    currentRelativePath: string
  ): string {
    const resolvedWorkspace = path.resolve(workspacePath)
    const canonicalWorkspace = this.resolveCanonicalPath(resolvedWorkspace)
    const canonicalChangePath = path.resolve(canonicalRepoRoot, currentRelativePath)

    if (isPathInsideRoot(canonicalWorkspace, canonicalChangePath)) {
      const relativeFromWorkspace = path.relative(canonicalWorkspace, canonicalChangePath)
      return path.resolve(resolvedWorkspace, relativeFromWorkspace)
    }

    return path.resolve(displayRepoRoot, currentRelativePath)
  }

  private toRelativeWorkspacePath(workspaceRoot: string, targetPath: string): string {
    const normalizedTarget = path.resolve(targetPath)
    const relativePath = path.relative(workspaceRoot, normalizedTarget)
    return relativePath.split(path.sep).join('/')
  }

  private resolvePreviewKind(mimeType: string, filePath: string): WorkspaceFilePreviewKind {
    const extension = path.extname(filePath).toLowerCase()

    if (mimeType === 'text/markdown' || ['.md', '.markdown', '.mdx'].includes(extension)) {
      return 'markdown'
    }

    if (
      mimeType === 'text/html' ||
      mimeType === 'application/xhtml+xml' ||
      ['.html', '.htm', '.xhtml'].includes(extension)
    ) {
      return 'html'
    }

    if (mimeType === 'application/pdf' || extension === '.pdf') {
      return 'pdf'
    }

    if (mimeType === 'image/svg+xml' || extension === '.svg') {
      return 'svg'
    }

    if (mimeType.startsWith('image/')) {
      return 'image'
    }

    if (
      mimeType === 'text/code' ||
      mimeType.startsWith('text/') ||
      TEXT_LIKE_MIME_TYPES.has(mimeType) ||
      mimeType.endsWith('+json') ||
      mimeType.endsWith('+xml')
    ) {
      return 'text'
    }

    return 'binary'
  }

  private inferLanguage(filePath: string, kind: WorkspaceFilePreviewKind): string | null {
    if (kind === 'markdown') return 'markdown'
    if (kind === 'html') return 'html'
    if (kind === 'svg') return 'svg'
    if (kind !== 'text') return null

    const extension = path.extname(filePath).slice(1).toLowerCase()
    return extension || null
  }

  private resolvePreviewUrl(
    workspaceRoot: string | null,
    filePath: string,
    kind: WorkspaceFilePreviewKind
  ): string | undefined {
    if (kind !== 'html' && kind !== 'pdf' && kind !== 'svg') {
      return undefined
    }

    if (workspaceRoot) {
      return createWorkspacePreviewUrl(workspaceRoot, filePath) ?? undefined
    }

    return createWorkspacePreviewFileUrl(filePath)
  }

  private stripMarkdownLinkDecorators(href: string): string {
    const trimmedHref = href.trim()
    const queryIndex = trimmedHref.indexOf('?')
    const hashIndex = trimmedHref.indexOf('#')
    const firstDecoratorIndex = [queryIndex, hashIndex]
      .filter((index) => index >= 0)
      .sort((left, right) => left - right)[0]

    if (firstDecoratorIndex == null) {
      return trimmedHref
    }

    return trimmedHref.slice(0, firstDecoratorIndex)
  }

  private isAbsoluteWindowsPath(value: string): boolean {
    return /^[a-zA-Z]:[\\/]/.test(value)
  }

  private isAbsoluteMarkdownPath(value: string): boolean {
    return value.startsWith('/') || this.isAbsoluteWindowsPath(value)
  }

  private resolveMarkdownLinkedPath(input: ResolveMarkdownLinkedFileInput): string | null {
    const rawHref = this.stripMarkdownLinkDecorators(input.href)
    if (!rawHref) {
      return null
    }

    if (rawHref.startsWith('file://')) {
      try {
        return path.resolve(fileURLToPath(rawHref))
      } catch {
        return null
      }
    }

    if (this.isAbsoluteMarkdownPath(rawHref)) {
      return path.resolve(rawHref)
    }

    const sourceFilePath = input.sourceFilePath?.trim() || null
    const workspacePath = input.workspacePath?.trim() || null
    const baseDir = sourceFilePath
      ? path.dirname(sourceFilePath)
      : workspacePath
        ? workspacePath
        : null

    if (!baseDir) {
      return null
    }

    return path.resolve(baseDir, rawHref)
  }

  private async runGitCommand(workspacePath: string, args: string[]): Promise<string | null> {
    try {
      const result = await execFileAsync('git', args, {
        cwd: workspacePath,
        env: { ...process.env, GIT_OPTIONAL_LOCKS: '0', LC_MESSAGES: 'C' },
        windowsHide: true,
        maxBuffer: 8 * 1024 * 1024
      })
      return result.stdout.trimEnd()
    } catch (error) {
      if (
        typeof error === 'object' &&
        error !== null &&
        'code' in error &&
        (error as { code?: string }).code === 'ENOENT'
      ) {
        return null
      }

      throw error
    }
  }

  private async resolveGitWorkspace(workspacePath: string): Promise<string | null> {
    try {
      const repoRoot = await this.runGitCommand(workspacePath, ['rev-parse', '--show-toplevel'])
      return repoRoot?.split(/\r?\n/)[0]?.trim() || null
    } catch {
      return null
    }
  }

  private normalizeGitPath(value: string): string {
    const trimmed = value.trim()
    if (trimmed.startsWith('"') && trimmed.endsWith('"')) {
      try {
        return JSON.parse(trimmed) as string
      } catch {
        return trimmed.slice(1, -1)
      }
    }
    return trimmed
  }

  private resolveGitChangeType(
    stagedStatus: string | null,
    unstagedStatus: string | null
  ): WorkspaceGitChangeType {
    const status = stagedStatus || unstagedStatus || '?'

    switch (status) {
      case 'A':
        return 'added'
      case 'D':
        return 'deleted'
      case 'R':
        return 'renamed'
      case 'C':
        return 'copied'
      case '?':
        return 'untracked'
      case '!':
        return 'ignored'
      case 'U':
        return 'unmerged'
      default:
        return 'modified'
    }
  }

  private parseBranchSummary(summary: string): {
    branch: string | null
    ahead: number
    behind: number
  } {
    const trimmed = summary.replace(/^##\s*/, '').trim()
    if (!trimmed) {
      return { branch: null, ahead: 0, behind: 0 }
    }

    // X26: handle unborn branches before the initial commit ("## No commits yet on <branch>"
    // or older Git's "## Initial commit on <branch>").
    const unbornMatch = trimmed.match(/^(?:No commits yet on|Initial commit on)\s+(.+)$/i)
    if (unbornMatch) {
      const unbornBranch = unbornMatch[1].trim().split('...')[0]?.trim() || null
      return { branch: unbornBranch, ahead: 0, behind: 0 }
    }

    const branchToken = trimmed.split(' ')[0] || ''
    const branchName = branchToken.split('...')[0]
    const aheadMatch = trimmed.match(/ahead (\d+)/)
    const behindMatch = trimmed.match(/behind (\d+)/)

    return {
      branch: branchName === 'HEAD' || branchName === '(no' ? null : branchName,
      ahead: aheadMatch ? Number(aheadMatch[1]) : 0,
      behind: behindMatch ? Number(behindMatch[1]) : 0
    }
  }

  async readDirectory(dirPath: string): Promise<WorkspaceFileNode[]> {
    if (!this.isPathAllowed(dirPath)) {
      console.warn(`[Workspace] Blocked read attempt for unauthorized path: ${dirPath}`)
      return []
    }
    return readDirectoryShallow(dirPath)
  }

  async expandDirectory(dirPath: string): Promise<WorkspaceFileNode[]> {
    if (!this.isPathAllowed(dirPath)) {
      console.warn(`[Workspace] Blocked expand attempt for unauthorized path: ${dirPath}`)
      return []
    }
    return readDirectoryShallow(dirPath)
  }

  async revealFileInFolder(filePath: string): Promise<void> {
    if (!this.isPathAllowed(filePath)) {
      console.warn(`[Workspace] Blocked reveal attempt for unauthorized path: ${filePath}`)
      return
    }

    const normalizedPath = path.resolve(filePath)

    try {
      getHostPorts().shell.showItemInFolder(normalizedPath)
    } catch (error) {
      console.error(`[Workspace] Failed to reveal path: ${normalizedPath}`, error)
    }
  }

  async openFile(filePath: string): Promise<void> {
    if (!this.isPathAllowed(filePath)) {
      console.warn(`[Workspace] Blocked open attempt for unauthorized path: ${filePath}`)
      return
    }

    const normalizedPath = path.resolve(filePath)
    const errorMessage = await getHostPorts().shell.openPath(normalizedPath)

    if (errorMessage) {
      throw new Error(errorMessage)
    }
  }

  async listFileOpenApps(filePath: string): Promise<WorkspaceFileOpenApp[]> {
    if (!this.isPathAllowed(filePath)) {
      console.warn(`[Workspace] Blocked open-with listing for unauthorized path: ${filePath}`)
      return []
    }

    return listFileOpenApps(path.resolve(filePath))
  }

  async openFileWithApp(filePath: string, appId: string): Promise<void> {
    if (!this.isPathAllowed(filePath)) {
      console.warn(`[Workspace] Blocked open-with attempt for unauthorized path: ${filePath}`)
      throw new Error('Path is not authorized for this workspace')
    }

    const normalizedPath = path.resolve(filePath)
    await openFileWithApp(normalizedPath, appId)
  }

  async resolveMarkdownLinkedFile(
    input: ResolveMarkdownLinkedFileInput
  ): Promise<WorkspaceLinkedFileResolution | null> {
    const candidatePath = this.resolveMarkdownLinkedPath(input)
    if (!candidatePath) return null

    const resolvedPath = this.resolveLinkedFilePath(candidatePath)
    if (!resolvedPath) return null

    if (!this.getWorkspaceRootForPath(resolvedPath) && !this.allowedExactPaths.has(resolvedPath)) {
      const { canceled, filePaths } = await getHostPorts().dialog.showOpenDialog({
        defaultPath: resolvedPath,
        properties: ['openFile']
      })
      if (canceled || !filePaths[0] || this.resolveLinkedFilePath(filePaths[0]) !== resolvedPath)
        return null
      this.allowedExactPaths.add(resolvedPath)
      registerWorkspacePreviewFile(resolvedPath)
    }

    const workspaceRoot = this.getWorkspaceRootForPath(resolvedPath)
    return {
      path: resolvedPath,
      name: path.basename(resolvedPath),
      relativePath: workspaceRoot
        ? this.toRelativeWorkspacePath(workspaceRoot, resolvedPath)
        : resolvedPath,
      workspaceRoot
    }
  }

  async readFilePreview(filePath: string): Promise<WorkspaceFilePreview | null> {
    if (!this.isPathAllowed(filePath)) {
      console.warn(`[Workspace] Blocked preview attempt for unauthorized path: ${filePath}`)
      return null
    }

    try {
      const stats = fs.statSync(filePath)
      if (!stats.isFile()) {
        return null
      }
    } catch {
      return null
    }

    try {
      const preparedFile = await this.fileService.prepareFileCompletely(
        filePath,
        undefined,
        'origin'
      )
      const normalizedPreparedPath = this.normalizePathForAccess(preparedFile.path)
      const workspaceRoot = this.getWorkspaceRootForPath(normalizedPreparedPath)
      if (!workspaceRoot && !this.allowedExactPaths.has(normalizedPreparedPath)) return null
      const kind = this.resolvePreviewKind(preparedFile.mimeType, normalizedPreparedPath)
      let previewContent =
        kind === 'image' ? (preparedFile.thumbnail ?? '') : (preparedFile.content ?? '')
      if (kind === 'svg' && !previewContent) {
        try {
          const stat = await fs.promises.stat(normalizedPreparedPath)
          if (stat.size <= 2 * 1024 * 1024) {
            previewContent = await fs.promises.readFile(normalizedPreparedPath, 'utf-8')
          }
        } catch {
          // leave empty if unreadable
        }
      }

      return {
        path: normalizedPreparedPath,
        relativePath: workspaceRoot
          ? this.toRelativeWorkspacePath(workspaceRoot, normalizedPreparedPath)
          : normalizedPreparedPath,
        name: preparedFile.name,
        mimeType: preparedFile.mimeType,
        kind,
        content: previewContent,
        previewUrl: this.resolvePreviewUrl(workspaceRoot, normalizedPreparedPath, kind),
        thumbnail: preparedFile.thumbnail,
        language: this.inferLanguage(normalizedPreparedPath, kind),
        metadata: {
          ...preparedFile.metadata
        }
      }
    } catch (error) {
      console.error(`[Workspace] Failed to read file preview: ${filePath}`, error)
      return null
    }
  }

  async writeFile(filePath: string, content: string): Promise<void> {
    const resolved = path.resolve(filePath)
    let lstat: fs.Stats | null = null
    try {
      lstat = await fs.promises.lstat(resolved)
    } catch (err) {
      if ((err as NodeJS.ErrnoException)?.code !== 'ENOENT') {
        throw err
      }
    }

    if (lstat) {
      if (!this.isPathAllowed(resolved)) {
        console.warn(`[Workspace] Blocked write attempt for unauthorized path: ${filePath}`)
        throw new Error('Path is not authorized for this workspace')
      }
      if (lstat.isSymbolicLink()) {
        const realTarget = path.normalize(await fs.promises.realpath(resolved))
        if (!this.allowedExactPaths.has(realTarget) && !this.getWorkspaceRootForPath(realTarget)) {
          console.warn(`[Workspace] Blocked symlink write outside workspace: ${filePath}`)
          throw new Error('Path is not authorized for this workspace')
        }
      }
      const stat = await fs.promises.stat(resolved)
      if (!stat.isFile()) {
        throw new Error('Target path is not a file')
      }
      await fs.promises.writeFile(resolved, content, 'utf-8')
      return
    }

    const realParent = this.normalizePathForAccess(path.dirname(resolved))
    if (!this.getWorkspaceRootForPath(realParent)) {
      console.warn(`[Workspace] Blocked write attempt for unauthorized path: ${filePath}`)
      throw new Error('Path is not authorized for this workspace')
    }
    await fs.promises.writeFile(path.join(realParent, path.basename(resolved)), content, 'utf-8')
  }

  async readFileBase64(
    filePath: string,
    maxBytes = 25 * 1024 * 1024
  ): Promise<{ base64: string; size: number }> {
    if (!this.isPathAllowed(filePath)) {
      console.warn(`[Workspace] Blocked binary read attempt for unauthorized path: ${filePath}`)
      throw new Error('Path is not authorized for this workspace')
    }
    const normalizedTarget = path.normalize(await fs.promises.realpath(path.resolve(filePath)))
    if (
      !this.allowedExactPaths.has(normalizedTarget) &&
      !this.getWorkspaceRootForPath(normalizedTarget)
    ) {
      console.warn(`[Workspace] Blocked binary read outside workspace: ${filePath}`)
      throw new Error('Path is not authorized for this workspace')
    }
    const stat = await fs.promises.stat(normalizedTarget)
    if (!stat.isFile()) {
      throw new Error('Target path is not a file')
    }
    const effectiveLimit = Math.min(Math.max(1, maxBytes), 25 * 1024 * 1024)
    if (stat.size > effectiveLimit) {
      throw new Error(
        `File size (${(stat.size / (1024 * 1024)).toFixed(1)} MB) exceeds inline preview limit.`
      )
    }
    const bytes = await fs.promises.readFile(normalizedTarget)
    return {
      base64: bytes.toString('base64'),
      size: bytes.byteLength
    }
  }

  async getGitStatus(workspacePath: string): Promise<WorkspaceGitState | null> {
    if (!this.isPathAllowed(workspacePath)) {
      console.warn(`[Workspace] Blocked git status attempt for unauthorized path: ${workspacePath}`)
      return null
    }

    const repoRoot = await this.resolveGitWorkspace(workspacePath)
    if (!repoRoot) {
      return null
    }
    const canonicalRepoRoot = this.resolveCanonicalPath(repoRoot)
    const displayRepoRoot = this.resolveDisplayRepoRoot(workspacePath, repoRoot)

    try {
      const output = await this.runGitCommand(workspacePath, [
        ...GIT_CONFIG_ARGS,
        'status',
        '--porcelain=v1',
        '--branch'
      ])
      if (output == null) {
        return null
      }

      const lines = output.split(/\r?\n/).filter(Boolean)
      const branchLine = lines.find((line) => line.startsWith('##'))
      const branchSummary = this.parseBranchSummary(branchLine ?? '')
      const changes = lines
        .filter((line) => !line.startsWith('##'))
        .map((line) => {
          const stagedStatus = line[0] && line[0] !== ' ' ? line[0] : null
          const unstagedStatus = line[1] && line[1] !== ' ' ? line[1] : null
          const rawPath = line.slice(3)
          const [previousPathPart, currentPathPart] = rawPath.includes(' -> ')
            ? rawPath.split(' -> ')
            : [null, rawPath]
          const currentRelativePath = this.normalizeGitPath(currentPathPart ?? rawPath)
          const previousPath = previousPathPart ? this.normalizeGitPath(previousPathPart) : null

          return {
            path: this.resolveDisplayChangePath(
              workspacePath,
              canonicalRepoRoot,
              displayRepoRoot,
              currentRelativePath
            ),
            relativePath: currentRelativePath,
            previousPath,
            stagedStatus,
            unstagedStatus,
            type: this.resolveGitChangeType(stagedStatus, unstagedStatus)
          }
        })

      return {
        workspacePath: displayRepoRoot,
        branch: branchSummary.branch,
        ahead: branchSummary.ahead,
        behind: branchSummary.behind,
        changes
      }
    } catch (error) {
      console.warn(`[Workspace] Failed to read git status for ${workspacePath}`, error)
      return null
    }
  }

  async getGitDiff(workspacePath: string, filePath?: string): Promise<WorkspaceGitDiff | null> {
    if (!this.isPathAllowed(workspacePath)) {
      console.warn(`[Workspace] Blocked git diff attempt for unauthorized path: ${workspacePath}`)
      return null
    }

    if (filePath && !this.isPathAllowed(filePath)) {
      console.warn(`[Workspace] Blocked git diff file attempt for unauthorized path: ${filePath}`)
      return null
    }

    const repoRoot = await this.resolveGitWorkspace(workspacePath)
    if (!repoRoot) {
      return null
    }

    // X25 + X27 + X28: canonicalize repoRoot and ancestor directories of filePath while
    // preserving the final entry name so symlinked workspace roots/subdirs resolve cleanly,
    // deleted files/directories remain diffable, and tracked symlinks are diffed as themselves
    // (mode 120000) rather than dereferenced to their target file.
    const canonicalRepoRoot = this.resolveCanonicalPath(repoRoot)
    let relativePath: string | null = null
    if (filePath) {
      const canonicalEntryPath = this.resolvePathPreservingLeaf(filePath)
      if (!isPathInsideRoot(canonicalRepoRoot, canonicalEntryPath)) {
        console.warn(
          `[Workspace] Blocked git diff file outside repository root: ${filePath} (repo: ${canonicalRepoRoot})`
        )
        return null
      }
      relativePath = this.toRelativeWorkspacePath(canonicalRepoRoot, canonicalEntryPath)
    }
    const fileArgs = relativePath ? ['--', relativePath] : []

    try {
      const [staged, unstaged] = await Promise.all([
        this.runGitCommand(canonicalRepoRoot, [
          ...GIT_CONFIG_ARGS,
          'diff',
          '--cached',
          '--find-renames',
          ...fileArgs
        ]),
        this.runGitCommand(canonicalRepoRoot, [
          ...GIT_CONFIG_ARGS,
          'diff',
          '--find-renames',
          ...fileArgs
        ])
      ])

      let resolvedUnstaged = unstaged ?? ''

      if (relativePath && !staged && !resolvedUnstaged) {
        const untracked = await this.runGitCommand(canonicalRepoRoot, [
          'ls-files',
          '--others',
          '--exclude-standard',
          '--',
          relativePath
        ])

        if (untracked && untracked.trim()) {
          resolvedUnstaged = await this.runGitDiffNoIndex(canonicalRepoRoot, relativePath)
        }
      }

      return {
        workspacePath: this.resolveDisplayRepoRoot(workspacePath, repoRoot),
        filePath: filePath ? path.resolve(filePath) : null,
        relativePath,
        staged: staged ?? '',
        unstaged: resolvedUnstaged
      }
    } catch (error) {
      console.warn(`[Workspace] Failed to read git diff for ${workspacePath}`, error)
      return null
    }
  }

  private async runGitDiffNoIndex(workspacePath: string, relativePath: string): Promise<string> {
    try {
      const result = await execFileAsync(
        'git',
        [...GIT_CONFIG_ARGS, 'diff', '--no-index', '--', '/dev/null', relativePath],
        {
          cwd: workspacePath,
          windowsHide: true,
          maxBuffer: 8 * 1024 * 1024
        }
      )
      return result.stdout.trimEnd()
    } catch (error) {
      if (
        typeof error === 'object' &&
        error !== null &&
        'code' in error &&
        (error as { code?: number }).code === 1 &&
        'stdout' in error &&
        typeof (error as { stdout?: unknown }).stdout === 'string'
      ) {
        return (error as { stdout: string }).stdout.trimEnd()
      }

      console.warn(`[Workspace] Failed to build untracked diff for ${relativePath}`, error)
      return ''
    }
  }

  async searchFiles(workspacePath: string, query: string): Promise<WorkspaceFileNode[]> {
    if (!this.isPathAllowed(workspacePath)) {
      console.warn(`[Workspace] Blocked search attempt for unauthorized path: ${workspacePath}`)
      return []
    }
    return await searchWorkspaceFiles(workspacePath, query)
  }
}

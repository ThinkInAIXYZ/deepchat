import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { dialog, shell } from 'electron'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { DEEPCHAT_EVENT_CHANNEL } from '../../../src/shared/contracts/channels'
import { createDeepchatEventEnvelope } from '../../../src/shared/contracts/events'

const { sendToAllWindowsMock, execFileMock } = vi.hoisted(() => ({
  sendToAllWindowsMock: vi.fn(),
  execFileMock: vi.fn()
}))

vi.mock('electron', () => ({
  dialog: { showOpenDialog: vi.fn() },
  shell: {
    showItemInFolder: vi.fn(),
    openPath: vi.fn().mockResolvedValue('')
  },
  protocol: {
    registerSchemesAsPrivileged: vi.fn()
  }
}))

vi.mock('fs', async () => {
  const actual = await vi.importActual<typeof import('node:fs')>('node:fs')
  return {
    __esModule: true,
    default: actual,
    ...actual
  }
})

vi.mock('path', async () => {
  const actual = await vi.importActual<typeof import('node:path')>('node:path')
  return {
    __esModule: true,
    default: actual,
    ...actual
  }
})

vi.mock('child_process', () => ({
  execFile: execFileMock
}))

import { WorkspaceService } from '../../../src/main/workspace'
import type { WorkspaceFilePort } from '../../../src/main/workspace/ports'
import type {
  IFileWatcherService,
  WatchBatchListener,
  WatcherEvent,
  WatchMode,
  WatchRequest,
  WatcherStatus,
  WatchStatusListener
} from '../../../src/main/platform/fileWatcher'
import {
  createWorkspacePreviewFileUrl,
  createWorkspacePreviewUrl,
  registerWorkspacePreviewFile,
  registerWorkspacePreviewRoot,
  resetWorkspacePreviewProtocolState,
  resolveWorkspacePreviewRequest,
  unregisterWorkspacePreviewFile,
  unregisterWorkspacePreviewRoot,
  WORKSPACE_PREVIEW_PROTOCOL
} from '../../../src/main/workspace/workspacePreviewProtocol'

function normalizeForAccess(value: string): string {
  try {
    return path.normalize(fs.realpathSync(value))
  } catch {
    return path.normalize(path.resolve(value))
  }
}

type FakeWatcher = {
  request: WatchRequest
  close: ReturnType<typeof vi.fn>
  emit(events: WatcherEvent[], mode?: WatchMode): void
  emitStatus(status: Partial<WatcherStatus>): void
}

function createFakeWatcherService() {
  const watchers: FakeWatcher[] = []
  const service: IFileWatcherService = {
    watch: vi.fn(async (request, onBatch: WatchBatchListener, onStatus?: WatchStatusListener) => {
      const watcher: FakeWatcher = {
        request,
        close: vi.fn().mockResolvedValue(undefined),
        emit(events, mode = 'native') {
          onBatch({
            watchId: request.id,
            rootPath: request.rootPath,
            purpose: request.purpose,
            hostKind: request.hostKind,
            mode,
            events,
            version: Date.now()
          })
        },
        emitStatus(status) {
          onStatus?.({
            watchId: request.id,
            rootPath: request.rootPath,
            purpose: request.purpose,
            hostKind: request.hostKind,
            health: status.health ?? 'healthy',
            mode: status.mode ?? 'native',
            reason: status.reason ?? 'ready',
            message: status.message,
            version: status.version ?? Date.now()
          })
        }
      }
      watchers.push(watcher)
      return {
        close: watcher.close
      }
    }),
    destroy: vi.fn().mockResolvedValue(undefined)
  }

  return {
    service,
    watchers
  }
}

const unusedWatcherService: IFileWatcherService = {
  watch: vi.fn(async () => ({ close: vi.fn().mockResolvedValue(undefined) })),
  destroy: vi.fn().mockResolvedValue(undefined)
}

function createWorkspaceService(
  files: WorkspaceFilePort,
  watcherService: IFileWatcherService = unusedWatcherService
): WorkspaceService {
  return new WorkspaceService(files, watcherService, {
    publishInvalidated: (event) =>
      sendToAllWindowsMock(
        DEEPCHAT_EVENT_CHANNEL,
        createDeepchatEventEnvelope('workspace.invalidated', event)
      ),
    publishWatchStatusChanged: (event) =>
      sendToAllWindowsMock(
        DEEPCHAT_EVENT_CHANNEL,
        createDeepchatEventEnvelope('workspace.watch.status.changed', event)
      )
  })
}

beforeEach(() => {
  resetWorkspacePreviewProtocolState()
})

afterEach(() => {
  resetWorkspacePreviewProtocolState()
})

describe('WorkspaceService watchers', () => {
  let workspacePath: string
  let presenter: WorkspaceService
  let fakeWatcherService: ReturnType<typeof createFakeWatcherService>

  beforeEach(() => {
    vi.useFakeTimers()
    fakeWatcherService = createFakeWatcherService()
    sendToAllWindowsMock.mockReset()
    execFileMock.mockReset()
    workspacePath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-workspace-'))
    fs.mkdirSync(path.join(workspacePath, '.git', 'refs'), { recursive: true })

    execFileMock.mockImplementation(
      (
        _command: string,
        args: string[],
        _options: unknown,
        callback: (error: Error | null, result?: { stdout: string; stderr: string }) => void
      ) => {
        if (args.includes('--show-toplevel')) {
          callback(null, { stdout: `${workspacePath}\n`, stderr: '' })
          return
        }

        if (args.includes('--git-path')) {
          const key = args.at(-1)!
          callback(null, { stdout: `.git/${key}\n`, stderr: '' })
          return
        }

        callback(null, { stdout: '', stderr: '' })
      }
    )

    presenter = createWorkspaceService(
      {
        prepareFileCompletely: vi.fn()
      } as any,
      fakeWatcherService.service
    )
  })

  afterEach(async () => {
    await presenter?.destroy()
    await vi.runAllTimersAsync()
    vi.useRealTimers()
    fs.rmSync(workspacePath, { recursive: true, force: true })
  })

  it('shares watcher runtimes by workspace and disposes them after the last unwatch', async () => {
    await presenter.registerWorkspace(workspacePath)

    await presenter.watchWorkspace(workspacePath)
    await presenter.watchWorkspace(workspacePath)

    expect(fakeWatcherService.watchers).toHaveLength(2)

    const [contentWatcher, gitWatcher] = fakeWatcherService.watchers

    await presenter.unwatchWorkspace(workspacePath)
    expect(contentWatcher.close).not.toHaveBeenCalled()
    expect(gitWatcher.close).not.toHaveBeenCalled()

    await presenter.unwatchWorkspace(workspacePath)
    expect(contentWatcher.close).toHaveBeenCalledTimes(1)
    expect(gitWatcher.close).toHaveBeenCalledTimes(1)
  })

  it('debounces file-system invalidations into a single fs refresh event', async () => {
    await presenter.registerWorkspace(workspacePath)
    await presenter.watchWorkspace(workspacePath)

    const [contentWatcher] = fakeWatcherService.watchers

    contentWatcher.emit([
      { type: 'create', path: path.join(workspacePath, 'a.ts') },
      { type: 'update', path: path.join(workspacePath, 'b.ts') }
    ])

    expect(sendToAllWindowsMock).not.toHaveBeenCalled()

    await vi.advanceTimersByTimeAsync(120)

    const typedCalls = sendToAllWindowsMock.mock.calls.filter(
      ([channel]) => channel === DEEPCHAT_EVENT_CHANNEL
    )

    expect(typedCalls).toHaveLength(1)
    expect(typedCalls[0]).toEqual([
      DEEPCHAT_EVENT_CHANNEL,
      {
        name: 'workspace.invalidated',
        payload: {
          workspacePath,
          kind: 'fs',
          source: 'watcher',
          version: expect.any(Number)
        }
      }
    ])
  })

  it('watches the git directory that holds linked worktree metadata', async () => {
    const mainGitDir = path.join(fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-main-')), '.git')
    const worktreeGitDir = path.join(mainGitDir, 'worktrees', 'feature')
    const gitPaths: Record<string, string> = {
      HEAD: path.join(worktreeGitDir, 'HEAD'),
      index: path.join(worktreeGitDir, 'index'),
      'packed-refs': path.join(mainGitDir, 'packed-refs'),
      refs: path.join(mainGitDir, 'refs')
    }
    execFileMock.mockImplementation(
      (
        _command: string,
        args: string[],
        _options: unknown,
        callback: (error: Error | null, result?: { stdout: string; stderr: string }) => void
      ) => {
        const stdout = args.includes('--show-toplevel')
          ? workspacePath
          : args.includes('--git-path')
            ? gitPaths[args.at(-1)!]
            : ''
        callback(null, { stdout: `${stdout}\n`, stderr: '' })
      }
    )

    await presenter.registerWorkspace(workspacePath)
    await presenter.watchWorkspace(workspacePath)

    const [, gitWatcher] = fakeWatcherService.watchers
    expect(gitWatcher.request.rootPath).toBe(mainGitDir)
    expect(gitWatcher.request.includes).toContain(gitPaths.HEAD)
    fs.rmSync(path.dirname(mainGitDir), { recursive: true, force: true })
  })

  it('removes failed watcher startup state so later calls can retry', async () => {
    await presenter.registerWorkspace(workspacePath)
    vi.mocked(fakeWatcherService.service.watch).mockRejectedValueOnce(new Error('watch failed'))

    await expect(presenter.watchWorkspace(workspacePath)).rejects.toThrow('watch failed')
    expect(fakeWatcherService.watchers).toHaveLength(0)

    await presenter.watchWorkspace(workspacePath)

    expect(fakeWatcherService.watchers).toHaveLength(2)
  })

  it('rejects when opening an authorized path returns an error message', async () => {
    const filePath = path.join(workspacePath, 'example.txt')
    fs.writeFileSync(filePath, '')
    await presenter.registerWorkspace(workspacePath)
    vi.mocked(shell.openPath).mockResolvedValueOnce('failed to open')

    await expect(presenter.openFile(filePath)).rejects.toThrow('failed to open')
    expect(shell.openPath).toHaveBeenCalledWith(filePath)
  })
})

describe('WorkspaceService git status', () => {
  let workspacePath: string
  let service: WorkspaceService

  beforeEach(async () => {
    const { execFile, execFileSync } =
      await vi.importActual<typeof import('node:child_process')>('node:child_process')
    execFileMock.mockReset()
    execFileMock.mockImplementation(
      (file: string, args: string[], options: object, callback: (...result: unknown[]) => void) => {
        execFile(file, args, { ...options, encoding: 'utf8' }, (error, stdout, stderr) =>
          callback(error && Object.assign(error, { stdout }), { stdout, stderr })
        )
      }
    )
    workspacePath = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-git-')))
    execFileSync('git', ['init', '--quiet'], { cwd: workspacePath })
    execFileSync('git', ['config', 'core.quotePath', 'true'], { cwd: workspacePath })
    service = new WorkspaceService({} as never, createFakeWatcherService().service)
    await service.registerWorkspace(workspacePath)
  })

  afterEach(async () => {
    await service.destroy()
    fs.rmSync(workspacePath, { recursive: true, force: true })
  })

  it('skips worktree inspection when a local Git filter would run', async () => {
    const { execFileSync } =
      await vi.importActual<typeof import('node:child_process')>('node:child_process')
    execFileSync('git', ['config', 'filter.custom.clean', 'unused'], { cwd: workspacePath })
    expect(await service.getGitStatus(workspacePath)).toBeNull()
    expect(await service.getGitDiff(workspacePath)).toBeNull()
  })

  it('respects a system clean filter when checking an unchanged file', async () => {
    const { execFileSync } =
      await vi.importActual<typeof import('node:child_process')>('node:child_process')
    const config = path.join(workspacePath, '.git', 'system-config')
    fs.writeFileSync(config, '[filter "demo"]\n  clean = tr a-z A-Z\n')
    fs.writeFileSync(path.join(workspacePath, '.gitattributes'), '*.txt filter=demo\n')
    fs.writeFileSync(path.join(workspacePath, 'file.txt'), 'hello\n')
    vi.stubEnv('GIT_CONFIG_SYSTEM', config)
    vi.stubEnv('GIT_CONFIG_NOSYSTEM', '0')
    try {
      execFileSync('git', ['add', '.'], { cwd: workspacePath })
      const diff = await service.getGitDiff(workspacePath)
      expect(diff?.staged).toContain('+HELLO')
      expect(diff?.unstaged).toBe('')
    } finally {
      vi.unstubAllEnvs()
    }
  })

  it('omits changes confined to a submodule worktree', async () => {
    const { execFileSync } =
      await vi.importActual<typeof import('node:child_process')>('node:child_process')
    const git = (cwd: string, ...args: string[]) =>
      execFileSync(
        'git',
        [
          '-c',
          'user.name=Test',
          '-c',
          'user.email=test@example.test',
          '-c',
          'commit.gpgSign=false',
          ...args
        ],
        { cwd, encoding: 'utf8' }
      )
    const child = path.join(workspacePath, 'child')
    git(workspacePath, 'init', '-q', 'child')
    fs.writeFileSync(path.join(child, 'notes'), 'original')
    git(child, 'add', 'notes')
    git(child, 'commit', '-qm', 'Initial')
    git(
      workspacePath,
      'update-index',
      '--add',
      '--cacheinfo',
      '160000',
      git(child, 'rev-parse', 'HEAD').trim(),
      'child'
    )
    git(workspacePath, 'commit', '-qm', 'Track child')
    fs.writeFileSync(path.join(child, 'notes'), 'changed')
    expect(git(workspacePath, 'status', '--porcelain', '--ignore-submodules=none')).toContain(
      'child'
    )
    expect((await service.getGitStatus(workspacePath))?.changes).toEqual([])
    expect(await service.getGitDiff(workspacePath)).toMatchObject({ staged: '', unstaged: '' })
  })

  it('reports and diffs files with non-ASCII names', async () => {
    const filePath = path.join(workspacePath, '文档.md')
    fs.writeFileSync(filePath, 'hello\n')

    const state = await service.getGitStatus(workspacePath)
    expect(state?.changes).toEqual([
      expect.objectContaining({ relativePath: '文档.md', path: filePath })
    ])

    const diff = await service.getGitDiff(workspacePath, filePath)
    expect(diff?.unstaged).toContain('+hello')
    expect(diff?.unstaged).toContain('b/文档.md')
    for (const [, args] of execFileMock.mock.calls) {
      expect(args).toContain('core.fsmonitor=false')
      if (args.includes('diff'))
        expect(args).toEqual(expect.arrayContaining(['--no-ext-diff', '--no-textconv']))
    }
  })

  it('diffs files of a workspace that is a subfolder of the repository', async () => {
    const { execFileSync } =
      await vi.importActual<typeof import('node:child_process')>('node:child_process')
    const packagePath = path.join(workspacePath, 'packages', 'app')
    const trackedPath = path.join(packagePath, 'tracked.txt')
    const untrackedPath = path.join(packagePath, 'untracked.txt')
    fs.mkdirSync(packagePath, { recursive: true })
    fs.writeFileSync(trackedPath, 'staged\n')
    execFileSync('git', ['add', '--all'], { cwd: workspacePath })
    fs.writeFileSync(trackedPath, 'unstaged\n')
    fs.writeFileSync(untrackedPath, 'untracked\n')
    await service.registerWorkspace(packagePath)

    const state = await service.getGitStatus(packagePath)
    expect(state?.changes.map((change) => change.path)).toEqual([trackedPath, untrackedPath])

    const tracked = await service.getGitDiff(packagePath, trackedPath)
    expect(tracked?.staged).toContain('+staged')
    expect(tracked?.unstaged).toContain('+unstaged')

    const untracked = await service.getGitDiff(packagePath, untrackedPath)
    expect(untracked?.unstaged).toContain('+untracked')
  })

  it('does not treat brackets in a file path as a pattern', async () => {
    const { execFileSync } =
      await vi.importActual<typeof import('node:child_process')>('node:child_process')
    const filePath = path.join(workspacePath, '[id].txt')
    const siblingPath = path.join(workspacePath, 'i.txt')
    fs.writeFileSync(filePath, 'selected\n')
    fs.writeFileSync(siblingPath, 'sibling\n')
    execFileSync('git', ['add', '--all'], { cwd: workspacePath })

    const diff = await service.getGitDiff(workspacePath, filePath)
    expect(diff?.staged).toContain('+selected')
    expect(diff?.staged).not.toContain('+sibling')
  })

  it('keeps a diff without a file path in the workspace folder', async () => {
    const { execFileSync } =
      await vi.importActual<typeof import('node:child_process')>('node:child_process')
    const packagePath = path.join(workspacePath, 'packages', 'app')
    fs.mkdirSync(packagePath, { recursive: true })
    fs.writeFileSync(path.join(packagePath, 'inside.txt'), 'inside\n')
    fs.writeFileSync(path.join(workspacePath, 'outside.txt'), 'outside\n')
    execFileSync('git', ['add', '--all'], { cwd: workspacePath })
    execFileSync('git', ['config', 'diff.relative', 'true'], { cwd: workspacePath })
    await service.registerWorkspace(packagePath)

    const diff = await service.getGitDiff(packagePath)
    expect(diff?.staged).toContain('+inside')
    expect(diff?.staged).not.toContain('+outside')
  })
})

describe('WorkspaceService readFilePreview', () => {
  let workspacePath: string

  beforeEach(() => {
    workspacePath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-workspace-preview-'))
  })

  afterEach(() => {
    fs.rmSync(workspacePath, { recursive: true, force: true })
  })

  it.each(['parent', 'child'])('uses the closest root with %s registered first', async (first) => {
    const root = path.join(workspacePath, 'secret-project')
    const ordinary = path.join(root, 'index.html')
    const hidden = path.join(root, 'credentials', 'index.html')
    fs.mkdirSync(path.dirname(hidden), { recursive: true })
    fs.writeFileSync(ordinary, 'page')
    fs.writeFileSync(hidden, 'private')
    const prepareFileCompletely = vi.fn().mockResolvedValue({
      path: ordinary,
      name: 'index.html',
      mimeType: 'text/html',
      content: 'page'
    })
    const service = createWorkspaceService({ prepareFileCompletely })
    await service.registerWorkspace(first === 'parent' ? workspacePath : root)
    await service.registerWorkspace(first === 'parent' ? root : workspacePath)
    const preview = await service.readFilePreview(ordinary)
    expect(preview?.relativePath).toBe('index.html')
    expect(preview?.content).toBe('page')
    expect(resolveWorkspacePreviewRequest(preview!.previewUrl!)).toBe(fs.realpathSync(ordinary))
    expect(await service.readFilePreview(hidden)).toBeNull()
    expect(resolveWorkspacePreviewRequest(createWorkspacePreviewUrl(root, hidden)!)).toBeNull()
    expect(prepareFileCompletely).toHaveBeenCalledTimes(1)
    prepareFileCompletely.mockResolvedValueOnce({ path: hidden })
    expect(await service.readFilePreview(ordinary)).toBeNull()
    await service.destroy()
  })

  it('blocks sensitive files before parsing and when serving preview assets', async () => {
    const prepareFileCompletely = vi.fn()
    const service = createWorkspaceService({ prepareFileCompletely })
    await service.registerWorkspace(workspacePath)
    const file = path.join(workspacePath, '.env.local')
    fs.writeFileSync(file, 'private')
    const alias = path.join(workspacePath, 'public.txt')
    fs.symlinkSync(file, alias)
    expect(await service.readFilePreview(alias)).toBeNull()
    expect(prepareFileCompletely).not.toHaveBeenCalled()
    expect(resolveWorkspacePreviewRequest(createWorkspacePreviewFileUrl(file))).toBeNull()
    const url = createWorkspacePreviewUrl(workspacePath, file)!
    expect(resolveWorkspacePreviewRequest(url)).toBeNull()
    expect(resolveWorkspacePreviewRequest(new URL('public.txt', url).href)).toBeNull()
    const sample = path.join(workspacePath, '.env.example')
    fs.writeFileSync(sample, 'example')
    expect(resolveWorkspacePreviewRequest(new URL('.env.example', url).href)).toBe(
      fs.realpathSync(sample)
    )
    await service.destroy()
  })

  it('classifies html, pdf, and svg files with workspace preview URLs', async () => {
    const prepareFileCompletely = vi
      .fn()
      .mockResolvedValueOnce({
        path: path.join(workspacePath, 'index.html'),
        name: 'index.html',
        mimeType: 'text/html',
        content: '<html></html>',
        thumbnail: '',
        metadata: {
          fileName: 'index.html',
          fileSize: 13,
          fileCreated: new Date('2024-01-01T00:00:00Z'),
          fileModified: new Date('2024-01-02T00:00:00Z')
        }
      })
      .mockResolvedValueOnce({
        path: path.join(workspacePath, 'manual.pdf'),
        name: 'manual.pdf',
        mimeType: 'application/pdf',
        content: 'page 1',
        thumbnail: '',
        metadata: {
          fileName: 'manual.pdf',
          fileSize: 2048,
          fileCreated: new Date('2024-01-01T00:00:00Z'),
          fileModified: new Date('2024-01-02T00:00:00Z')
        }
      })
      .mockResolvedValueOnce({
        path: path.join(workspacePath, 'diagram.svg'),
        name: 'diagram.svg',
        mimeType: 'image/svg+xml',
        content: '<svg></svg>',
        thumbnail: '',
        metadata: {
          fileName: 'diagram.svg',
          fileSize: 128,
          fileCreated: new Date('2024-01-01T00:00:00Z'),
          fileModified: new Date('2024-01-02T00:00:00Z')
        }
      })

    const presenter = createWorkspaceService({
      prepareFileCompletely
    } as any)

    const htmlPath = path.join(workspacePath, 'index.html')
    const pdfPath = path.join(workspacePath, 'manual.pdf')
    const svgPath = path.join(workspacePath, 'diagram.svg')
    fs.writeFileSync(htmlPath, '<html></html>')
    fs.writeFileSync(pdfPath, 'pdf')
    fs.writeFileSync(svgPath, '<svg></svg>')

    await presenter.registerWorkspace(workspacePath)

    const htmlPreview = await presenter.readFilePreview(htmlPath)
    const pdfPreview = await presenter.readFilePreview(pdfPath)
    const svgPreview = await presenter.readFilePreview(svgPath)

    expect(htmlPreview?.kind).toBe('html')
    expect(htmlPreview?.previewUrl).toBe(createWorkspacePreviewUrl(workspacePath, htmlPath))
    expect(pdfPreview?.kind).toBe('pdf')
    expect(pdfPreview?.previewUrl).toBe(createWorkspacePreviewUrl(workspacePath, pdfPath))
    expect(pdfPreview?.content).toBe('page 1')
    expect(svgPreview?.kind).toBe('svg')
    expect(svgPreview?.previewUrl).toBe(createWorkspacePreviewUrl(workspacePath, svgPath))
  })
})

describe('WorkspaceService resolveMarkdownLinkedFile', () => {
  let workspacePath: string
  let outsideFilePath: string

  beforeEach(() => {
    workspacePath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-workspace-links-'))
    fs.mkdirSync(path.join(workspacePath, 'docs', 'nested'), { recursive: true })
    fs.writeFileSync(path.join(workspacePath, 'docs', 'guide.md'), '# Guide')
    fs.writeFileSync(path.join(workspacePath, 'docs', 'nested', 'child.md'), '# Child')
    fs.writeFileSync(path.join(workspacePath, 'docs', 'root.md'), '# Root')
    const outsideDir = fs.mkdtempSync(path.join(os.tmpdir(), 'secret-project-'))
    outsideFilePath = path.join(outsideDir, 'page.html')
    fs.writeFileSync(outsideFilePath, '<html></html>')
  })

  afterEach(() => {
    fs.rmSync(workspacePath, { recursive: true, force: true })
    fs.rmSync(path.dirname(outsideFilePath), { recursive: true, force: true })
  })

  it('grants an outside file only when the user selects that file', async () => {
    const prepareFileCompletely = vi.fn().mockResolvedValue({
      path: outsideFilePath,
      name: path.basename(outsideFilePath),
      mimeType: 'text/html',
      content: '<html></html>',
      thumbnail: '',
      metadata: {
        fileName: path.basename(outsideFilePath),
        fileSize: 13,
        fileCreated: new Date('2024-01-01T00:00:00Z'),
        fileModified: new Date('2024-01-02T00:00:00Z')
      }
    })

    const presenter = createWorkspaceService({
      prepareFileCompletely
    } as any)

    await presenter.registerWorkspace(workspacePath)

    const link = { workspacePath, href: outsideFilePath }
    const picker = vi.mocked(dialog.showOpenDialog)
    picker.mockResolvedValueOnce({ canceled: true, filePaths: [] })
    expect(await presenter.resolveMarkdownLinkedFile(link)).toBeNull()
    picker.mockResolvedValueOnce({
      canceled: false,
      filePaths: [path.join(workspacePath, 'docs', 'root.md')]
    })
    expect(await presenter.resolveMarkdownLinkedFile(link)).toBeNull()
    expect(await presenter.readFilePreview(outsideFilePath)).toBeNull()
    expect(prepareFileCompletely).not.toHaveBeenCalled()

    picker.mockResolvedValueOnce({ canceled: false, filePaths: [outsideFilePath] })
    const resolution = await presenter.resolveMarkdownLinkedFile(link)
    const preview = await presenter.readFilePreview(outsideFilePath)

    expect(resolution).toEqual({
      path: normalizeForAccess(outsideFilePath),
      name: path.basename(outsideFilePath),
      relativePath: normalizeForAccess(outsideFilePath),
      workspaceRoot: null
    })
    expect(preview?.path).toBe(normalizeForAccess(outsideFilePath))
    expect(preview?.previewUrl).toBe(createWorkspacePreviewFileUrl(outsideFilePath))
    expect(preview?.relativePath).toBe(normalizeForAccess(outsideFilePath))
    expect(resolveWorkspacePreviewRequest(preview!.previewUrl!)).toBe(
      normalizeForAccess(outsideFilePath)
    )
  })
})

describe('workspacePreviewProtocol helpers', () => {
  let workspacePath: string

  beforeEach(() => {
    workspacePath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-workspace-protocol-'))
    fs.mkdirSync(path.join(workspacePath, 'docs', 'assets'), { recursive: true })
  })

  afterEach(() => {
    fs.rmSync(workspacePath, { recursive: true, force: true })
  })

  it('rejects unregistered roots and outside-root preview URLs', () => {
    const htmlPath = path.join(workspacePath, 'docs', 'index.html')
    fs.writeFileSync(htmlPath, '<html></html>')

    registerWorkspacePreviewRoot(workspacePath)

    const previewUrl = createWorkspacePreviewUrl(workspacePath, htmlPath)

    unregisterWorkspacePreviewRoot(workspacePath)
    expect(resolveWorkspacePreviewRequest(previewUrl!)).toBeNull()

    registerWorkspacePreviewRoot(workspacePath)
    expect(
      createWorkspacePreviewUrl(workspacePath, path.join(workspacePath, '..', 'outside.txt'))
    ).toBeNull()
  })

  it('resolves exact-file preview URLs without exposing sibling assets', () => {
    const outsideFilePath = path.join(workspacePath, 'docs', 'standalone.html')
    fs.writeFileSync(outsideFilePath, '<html></html>')

    registerWorkspacePreviewFile(outsideFilePath)

    const previewUrl = createWorkspacePreviewFileUrl(outsideFilePath)
    expect(previewUrl).toMatch(new RegExp(`^${WORKSPACE_PREVIEW_PROTOCOL}://file-`))
    expect(resolveWorkspacePreviewRequest(previewUrl)).toBe(normalizeForAccess(outsideFilePath))

    const assetUrl = new URL('assets/app.css', previewUrl).href
    expect(resolveWorkspacePreviewRequest(assetUrl)).toBeNull()

    unregisterWorkspacePreviewFile(outsideFilePath)
    expect(resolveWorkspacePreviewRequest(previewUrl)).toBeNull()
  })
})

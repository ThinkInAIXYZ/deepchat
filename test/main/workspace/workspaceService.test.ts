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
        if (args[1] === '--show-toplevel') {
          callback(null, { stdout: `${workspacePath}\n`, stderr: '' })
          return
        }

        if (args[1] === '--git-path') {
          const key = args[2]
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
        const stdout =
          args[1] === '--show-toplevel'
            ? workspacePath
            : args[1] === '--git-path'
              ? gitPaths[args[2]]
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
    outsideFilePath = workspacePath + '.html'
    fs.writeFileSync(outsideFilePath, '<html></html>')
  })

  afterEach(() => {
    fs.rmSync(workspacePath, { recursive: true, force: true })
    fs.rmSync(outsideFilePath, { force: true })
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

describe('WorkspaceService writeFile, readFileBase64, and JSON preview schema', () => {
  let workspacePath: string
  let outsidePath: string

  beforeEach(() => {
    workspacePath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-workspace-io-'))
    outsidePath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-workspace-outside-'))
  })

  afterEach(() => {
    fs.rmSync(workspacePath, { recursive: true, force: true })
    fs.rmSync(outsidePath, { recursive: true, force: true })
  })

  it('writes authorized workspace files and blocks outside paths or symlink escapes', async () => {
    const service = createWorkspaceService()
    await service.registerWorkspace(workspacePath)

    const insideFile = path.join(workspacePath, 'notes.txt')
    fs.writeFileSync(insideFile, 'before')
    await service.writeFile(insideFile, 'after')
    expect(fs.readFileSync(insideFile, 'utf-8')).toBe('after')

    const outsideFile = path.join(outsidePath, 'secret.txt')
    fs.writeFileSync(outsideFile, 'untouched')
    await expect(service.writeFile(outsideFile, 'pwned')).rejects.toThrow(/not authorized/i)
    expect(fs.readFileSync(outsideFile, 'utf-8')).toBe('untouched')

    const escapeLink = path.join(workspacePath, 'escape.txt')
    fs.symlinkSync(outsideFile, escapeLink)
    await expect(service.writeFile(escapeLink, 'pwned')).rejects.toThrow(/not authorized/i)
    expect(fs.readFileSync(outsideFile, 'utf-8')).toBe('untouched')
  })

  it('reads authorized binary files as base64 with size cap and blocks unauthorized paths', async () => {
    const service = createWorkspaceService()
    await service.registerWorkspace(workspacePath)

    const pdfPath = path.join(workspacePath, 'sample.pdf')
    const bytes = Buffer.from('%PDF-1.4\nhello')
    fs.writeFileSync(pdfPath, bytes)

    const result = await service.readFileBase64(pdfPath)
    expect(result).toEqual({
      base64: bytes.toString('base64'),
      size: bytes.byteLength
    })

    await expect(service.readFileBase64(pdfPath, 4)).rejects.toThrow(
      /exceeds inline preview limit/i
    )

    const outsidePdf = path.join(outsidePath, 'outside.pdf')
    fs.writeFileSync(outsidePdf, bytes)
    await expect(service.readFileBase64(outsidePdf)).rejects.toThrow(/not authorized/i)
  })

  it('coerces ISO date strings in WorkspaceFilePreviewSchema from JSON-RPC', async () => {
    const { WorkspaceFilePreviewSchema } = await import('@shared/contracts/domainSchemas')
    const parsed = WorkspaceFilePreviewSchema.parse({
      path: '/workspace/a.txt',
      relativePath: 'a.txt',
      name: 'a.txt',
      mimeType: 'text/plain',
      kind: 'text',
      content: 'hi',
      metadata: {
        fileName: 'a.txt',
        fileSize: 2,
        fileCreated: '2026-12-24T01:00:00.000Z',
        fileModified: '2026-12-24T02:00:00.000Z'
      }
    })
    expect(parsed.metadata.fileCreated).toBeInstanceOf(Date)
    expect(parsed.metadata.fileModified).toBeInstanceOf(Date)
    expect(parsed.metadata.fileCreated.toISOString()).toBe('2026-12-24T01:00:00.000Z')
  })

  it('classifies .html and .htm files as html even when CodeFileAdapter reports text/code (S04)', async () => {
    const htmlPath = path.join(workspacePath, 'page.html')
    const htmPath = path.join(workspacePath, 'page.htm')
    const svgPath = path.join(workspacePath, 'art.svg')
    fs.writeFileSync(htmlPath, '<!doctype html><html><body><h1>QA HTML 7281</h1></body></html>')
    fs.writeFileSync(htmPath, '<!doctype html><html><body><h1>QA HTM 7281</h1></body></html>')
    fs.writeFileSync(svgPath, '<svg width="320" height="150"><rect fill="green"/></svg>')

    const prepareFileCompletely = vi.fn(async (targetPath: string) => ({
      path: targetPath,
      name: path.basename(targetPath),
      mimeType: targetPath.endsWith('.svg') ? 'image/svg+xml' : 'text/code',
      content: targetPath.endsWith('.svg') ? '' : fs.readFileSync(targetPath, 'utf-8'),
      thumbnail: '',
      metadata: {
        fileName: path.basename(targetPath),
        fileSize: fs.statSync(targetPath).size,
        fileCreated: new Date('2026-01-01T00:00:00Z'),
        fileModified: new Date('2026-01-01T00:00:00Z')
      }
    }))

    const service = createWorkspaceService({ prepareFileCompletely } as any)
    await service.registerWorkspace(workspacePath)

    const htmlPreview = await service.readFilePreview(htmlPath)
    const htmPreview = await service.readFilePreview(htmPath)
    const svgPreview = await service.readFilePreview(svgPath)

    expect(htmlPreview?.kind).toBe('html')
    expect(htmPreview?.kind).toBe('html')
    expect(svgPreview?.kind).toBe('svg')
    expect(svgPreview?.content).toContain('<svg')
  })

  it('X25/X26: resolves symlinked workspace git status/diff paths and parses unborn branch summaries', async () => {
    const realRoot = fs.realpathSync(workspacePath)
    const symlinkBase = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-workspace-link-'))
    const linkRoot = path.join(symlinkBase, 'work-link')
    fs.symlinkSync(realRoot, linkRoot)
    const fileInLink = path.join(linkRoot, 'actual.txt')
    fs.writeFileSync(fileInLink, 'hello\n')

    const outsideFile = path.join(outsidePath, 'secret.txt')
    fs.writeFileSync(outsideFile, 'secret\n')
    const escapeLink = path.join(linkRoot, 'escape.txt')
    fs.symlinkSync(outsideFile, escapeLink)

    const diffCalls: Array<{ cwd?: string; args: string[] }> = []
    let statusOutput = '## No commits yet on main\nMM actual.txt\n?? icon.png\n'

    execFileMock.mockReset()
    execFileMock.mockImplementation(
      (
        _command: string,
        args: string[],
        options: { cwd?: string } | undefined,
        callback: (error: Error | null, result?: { stdout: string; stderr: string }) => void
      ) => {
        if (args[1] === '--show-toplevel') {
          callback(null, { stdout: `${realRoot}\n`, stderr: '' })
          return
        }
        if (args.includes('status')) {
          callback(null, { stdout: statusOutput, stderr: '' })
          return
        }
        if (args.includes('diff')) {
          diffCalls.push({ cwd: options?.cwd, args })
          const isCached = args.includes('--cached')
          callback(null, {
            stdout: isCached
              ? '--- a/actual.txt\n+++ b/actual.txt\n+QA_CHANGE\n'
              : '--- a/actual.txt\n+++ b/actual.txt\n+SECOND_CHANGE\n',
            stderr: ''
          })
          return
        }
        callback(null, { stdout: '', stderr: '' })
      }
    )

    try {
      const service = createWorkspaceService({ prepareFileCompletely: vi.fn() } as any)
      await service.registerWorkspace(linkRoot)

      // X25 + X26: symlinked root preserves linkRoot prefix on change paths AND parses unborn branch name
      const statusUnborn = await service.getGitStatus(linkRoot)
      expect(statusUnborn?.branch).toBe('main')
      expect(statusUnborn?.workspacePath).toBe(path.resolve(linkRoot))
      expect(statusUnborn?.changes.map((c) => c.path)).toEqual([
        path.resolve(linkRoot, 'actual.txt'),
        path.resolve(linkRoot, 'icon.png')
      ])

      // X25: git diff resolves canonical repo-relative path ("actual.txt", never "../..") with cwd=realRoot
      const diff = await service.getGitDiff(linkRoot, fileInLink)
      expect(diff?.relativePath).toBe('actual.txt')
      expect(diff?.staged).toContain('QA_CHANGE')
      expect(diff?.unstaged).toContain('SECOND_CHANGE')
      expect(diffCalls.length).toBe(2)
      for (const call of diffCalls) {
        expect(call.cwd).toBe(realRoot)
        expect(call.args.slice(-2)).toEqual(['--', 'actual.txt'])
      }

      // X25 security boundary: symlink escaping outside workspace remains blocked
      expect(await service.getGitDiff(linkRoot, escapeLink)).toBeNull()

      // X26 additional branch summary formats
      for (const [header, expectedBranch, expectedAhead, expectedBehind] of [
        ['## No commits yet on feat/nsh-migration', 'feat/nsh-migration', 0, 0],
        ['## Initial commit on develop', 'develop', 0, 0],
        ['## HEAD (no branch)', null, 0, 0],
        ['## main...origin/main [ahead 2, behind 1]', 'main', 2, 1]
      ] as const) {
        statusOutput = `${header}\n`
        const st = await service.getGitStatus(linkRoot)
        expect(st?.branch).toBe(expectedBranch)
        expect(st?.ahead).toBe(expectedAhead)
        expect(st?.behind).toBe(expectedBehind)
      }
    } finally {
      fs.rmSync(symlinkBase, { recursive: true, force: true })
    }
  })

  it('X27/X28/X29 (real git): diffs deleted files/dirs via symlink roots, diffs retargeted/dangling symlinks as mode 120000 without target bleed, and maps differently-named subdir symlinks to workspace tree paths', async () => {
    const actualCp =
      await vi.importActual<typeof import('node:child_process')>('node:child_process')
    execFileMock.mockReset()
    execFileMock.mockImplementation(
      (
        command: string,
        args: string[],
        options: Record<string, unknown>,
        callback: (error: Error | null, result?: { stdout: string; stderr: string }) => void
      ) => {
        actualCp.execFile(command, args, options as never, (error, stdout, stderr) => {
          callback(error, { stdout: String(stdout ?? ''), stderr: String(stderr ?? '') })
        })
      }
    )

    const gitSync = (cwd: string, args: string[]) =>
      actualCp.execFileSync('git', args, {
        cwd,
        env: {
          ...process.env,
          GIT_AUTHOR_NAME: 'QA',
          GIT_AUTHOR_EMAIL: 'qa@example.com',
          GIT_COMMITTER_NAME: 'QA',
          GIT_COMMITTER_EMAIL: 'qa@example.com'
        },
        encoding: 'utf-8'
      })

    const realRepo = fs.realpathSync(workspacePath)
    const aliasBase = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-git-alias-'))
    const rootLink = path.join(aliasBase, 'repo-alias')
    const nestedLink = path.join(aliasBase, 'nested')

    try {
      gitSync(realRepo, ['init', '-b', 'main'])
      fs.writeFileSync(path.join(realRepo, 'removed.txt'), 'DELETED_MARKER\n')
      fs.mkdirSync(path.join(realRepo, 'gone-dir'), { recursive: true })
      fs.writeFileSync(path.join(realRepo, 'gone-dir', 'child.txt'), 'GONE_DIR_MARKER\n')
      fs.writeFileSync(path.join(realRepo, 'first.txt'), 'FIRST\n')
      fs.writeFileSync(path.join(realRepo, 'second.txt'), 'SECOND\n')
      fs.symlinkSync('first.txt', path.join(realRepo, 'active.txt'))
      fs.mkdirSync(path.join(realRepo, 'sub'), { recursive: true })
      fs.writeFileSync(path.join(realRepo, 'sub', 'file.txt'), 'BASE\n')
      gitSync(realRepo, ['add', '.'])
      gitSync(realRepo, ['commit', '-m', 'init'])

      fs.symlinkSync(realRepo, rootLink)
      fs.symlinkSync(path.join(realRepo, 'sub'), nestedLink)

      // Create outside file + escaping symlinks for security checks
      const outsideSecret = path.join(outsidePath, 'secret.txt')
      fs.writeFileSync(outsideSecret, 'SECRET\n')
      fs.symlinkSync(outsideSecret, path.join(realRepo, 'escape-existing.txt'))
      fs.symlinkSync(
        path.join(outsidePath, 'nonexistent.txt'),
        path.join(realRepo, 'escape-dangling.txt')
      )

      const service = createWorkspaceService({ prepareFileCompletely: vi.fn() } as any)
      await service.registerWorkspace(rootLink)

      // X27: deleted single file & deleted parent directory via symlinked workspace root (unstaged AND staged)
      fs.unlinkSync(path.join(realRepo, 'removed.txt'))
      fs.rmSync(path.join(realRepo, 'gone-dir'), { recursive: true, force: true })

      const delUnstaged = await service.getGitDiff(rootLink, path.join(rootLink, 'removed.txt'))
      expect(delUnstaged?.relativePath).toBe('removed.txt')
      expect(delUnstaged?.unstaged).toContain('-DELETED_MARKER')

      const delDirUnstaged = await service.getGitDiff(
        rootLink,
        path.join(rootLink, 'gone-dir', 'child.txt')
      )
      expect(delDirUnstaged?.relativePath).toBe('gone-dir/child.txt')
      expect(delDirUnstaged?.unstaged).toContain('-GONE_DIR_MARKER')

      gitSync(realRepo, ['add', '-A', 'removed.txt', 'gone-dir/child.txt'])
      const delStaged = await service.getGitDiff(rootLink, path.join(rootLink, 'removed.txt'))
      expect(delStaged?.relativePath).toBe('removed.txt')
      expect(delStaged?.staged).toContain('-DELETED_MARKER')
      expect(await service.getGitDiff(rootLink, path.join(outsidePath, 'removed.txt'))).toBeNull()

      // X28: retargeted symlink active.txt -> second.txt must diff active.txt (mode 120000), NEVER second.txt's content!
      fs.unlinkSync(path.join(realRepo, 'active.txt'))
      fs.symlinkSync('second.txt', path.join(realRepo, 'active.txt'))
      const linkOnlyDiff = await service.getGitDiff(rootLink, path.join(rootLink, 'active.txt'))
      expect(linkOnlyDiff?.relativePath).toBe('active.txt')
      expect(linkOnlyDiff?.unstaged).toContain('120000')
      expect(linkOnlyDiff?.unstaged).toContain('-first.txt')
      expect(linkOnlyDiff?.unstaged).toContain('+second.txt')

      // Modify second.txt as well -> active.txt diff must STILL show only the symlink change, not OTHER_FILE_CONTENT
      fs.appendFileSync(path.join(realRepo, 'second.txt'), 'OTHER_FILE_CONTENT\n')
      const linkWithDirtyTarget = await service.getGitDiff(
        rootLink,
        path.join(rootLink, 'active.txt')
      )
      expect(linkWithDirtyTarget?.relativePath).toBe('active.txt')
      expect(linkWithDirtyTarget?.unstaged).toContain('+second.txt')
      expect(linkWithDirtyTarget?.unstaged).not.toContain('OTHER_FILE_CONTENT')

      // Stage both independently -> active.txt staged diff still shows only link change
      gitSync(realRepo, ['add', 'active.txt', 'second.txt'])
      const linkStaged = await service.getGitDiff(rootLink, path.join(rootLink, 'active.txt'))
      expect(linkStaged?.relativePath).toBe('active.txt')
      expect(linkStaged?.staged).toContain('+second.txt')
      expect(linkStaged?.staged).not.toContain('OTHER_FILE_CONTENT')

      // Dangling symlink pointing to non-existent file inside repo is still diffed cleanly as active.txt
      fs.unlinkSync(path.join(realRepo, 'active.txt'))
      fs.symlinkSync('missing-target.txt', path.join(realRepo, 'active.txt'))
      const danglingInRepo = await service.getGitDiff(rootLink, path.join(rootLink, 'active.txt'))
      expect(danglingInRepo?.relativePath).toBe('active.txt')
      expect(danglingInRepo?.unstaged).toContain('+missing-target.txt')

      // Security boundary: symlinks escaping outside workspace (existing OR dangling) stay blocked
      expect(
        await service.getGitDiff(rootLink, path.join(rootLink, 'escape-existing.txt'))
      ).toBeNull()
      expect(
        await service.getGitDiff(rootLink, path.join(rootLink, 'escape-dangling.txt'))
      ).toBeNull()

      // X29: differently-named symlink "nested" pointing to repo subdir "sub" maps file status paths to nested/file.txt
      fs.appendFileSync(path.join(realRepo, 'sub', 'file.txt'), 'STAGED_LINE\n')
      gitSync(realRepo, ['add', 'sub/file.txt'])
      fs.appendFileSync(path.join(realRepo, 'sub', 'file.txt'), 'WORKTREE_LINE\n')

      const nestedService = createWorkspaceService({ prepareFileCompletely: vi.fn() } as any)
      await nestedService.registerWorkspace(nestedLink)

      const nestedStatus = await nestedService.getGitStatus(nestedLink)
      const expectedTreePath = path.resolve(nestedLink, 'file.txt')
      const matchedChange = nestedStatus?.changes.find((c) => c.relativePath === 'sub/file.txt')
      expect(matchedChange).toBeDefined()
      expect(matchedChange?.path).toBe(expectedTreePath)
      expect(matchedChange?.stagedStatus).toBe('M')
      expect(matchedChange?.unstagedStatus).toBe('M')

      const nestedDiff = await nestedService.getGitDiff(nestedLink, expectedTreePath)
      expect(nestedDiff?.relativePath).toBe('sub/file.txt')
      expect(nestedDiff?.staged).toContain('+STAGED_LINE')
      expect(nestedDiff?.unstaged).toContain('+WORKTREE_LINE')
    } finally {
      fs.rmSync(aliasBase, { recursive: true, force: true })
    }
  })
})

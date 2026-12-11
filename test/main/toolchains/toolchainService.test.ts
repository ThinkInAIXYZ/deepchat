import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  symlinkSync,
  writeFileSync
} from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')
import { NODE_MODULE_VERSION, NODE_PIN } from '../../../src/main/toolchains/catalog'
import { mergeDetectionEnv } from '../../../src/main/toolchains/detectionEnv'
import { inspectNodeExecutableResult, ToolchainService } from '../../../src/main/toolchains/service'

function writeExecutable(filePath: string): void {
  mkdirSync(path.dirname(filePath), { recursive: true })
  writeFileSync(filePath, '')
  chmodSync(filePath, 0o755)
}

function seedNodeTree(rootDir: string, includeCorepack = true): void {
  writeExecutable(path.join(rootDir, 'bin', 'node'))
  writeExecutable(path.join(rootDir, 'bin', 'npm'))
  writeExecutable(path.join(rootDir, 'bin', 'npx'))
  if (includeCorepack) writeExecutable(path.join(rootDir, 'bin', 'corepack'))
}

function seedUvTree(rootDir: string): void {
  writeExecutable(path.join(rootDir, 'uv'))
  writeExecutable(path.join(rootDir, 'uvx'))
}

function createService(options?: {
  appPath?: string
  userDataDir?: string
  platform?: NodeJS.Platform
  env?: NodeJS.ProcessEnv
  onMissing?: (missing: { kind: string; reason: string }[]) => void
  onStateChanged?: () => void
  inspectNode?: () => { version: string; modules: number } | null | undefined
}): { service: ToolchainService; appPath: string; userDataDir: string } {
  const appPath = options?.appPath ?? mkdtempSync(path.join(os.tmpdir(), 'dc-app-'))
  const userDataDir = options?.userDataDir ?? mkdtempSync(path.join(os.tmpdir(), 'dc-data-'))
  const service = new ToolchainService({
    appPath,
    userDataDir,
    platform: options?.platform ?? 'darwin',
    env: options?.env ?? { PATH: '' },
    onStateChanged: options?.onStateChanged,
    inspectNode:
      options?.inspectNode ?? (() => ({ version: NODE_PIN, modules: NODE_MODULE_VERSION })),
    onMissing: options?.onMissing
  })
  return { service, appPath, userDataDir }
}

afterEach(() => {
  ToolchainService.resetForTests()
})

describe('ToolchainService', () => {
  it('migrates to system when bundled files are absent and PATH is complete', () => {
    const systemRoot = mkdtempSync(path.join(os.tmpdir(), 'dc-sys-'))
    seedNodeTree(systemRoot, false)
    seedUvTree(systemRoot)
    const { service, userDataDir } = createService({
      env: { PATH: path.join(systemRoot, 'bin') + ':' + systemRoot }
    })

    expect(service.getState().node).toEqual({ source: 'system' })
    expect(service.getState().uv).toEqual({ source: 'system' })
    expect(service.resolve('node').node).toBe(path.join(systemRoot, 'bin', 'node'))
    expect(
      JSON.parse(readFileSync(path.join(userDataDir, 'toolchains', 'state.json'), 'utf8'))
    ).toMatchObject({
      node: { source: 'system' },
      uv: { source: 'system' },
      cloudflared: { source: 'unconfigured' }
    })
  })

  it('rewrites node and uv commands to resolved absolute paths', () => {
    const { service, appPath } = createService()
    seedNodeTree(path.join(appPath, 'runtime', 'node'), false)
    seedUvTree(path.join(appPath, 'runtime', 'uv'))

    expect(service.rewriteCommand('npx', ['-y', 'server'])).toEqual({
      command: path.join(appPath, 'runtime', 'node', 'bin', 'npx'),
      args: ['-y', 'server']
    })
    expect(service.rewriteCommand('uvx', ['tool'])).toEqual({
      command: path.join(appPath, 'runtime', 'uv', 'uvx'),
      args: ['tool']
    })
    expect(service.rewriteCommand('python', ['app.py'])).toEqual({
      command: 'python',
      args: ['app.py']
    })
    expect(service.rewriteCommand('npx', ['server', path.join('/Users/me', 'node')])).toEqual({
      command: path.join(appPath, 'runtime', 'node', 'bin', 'npx'),
      args: ['server', path.join('/Users/me', 'node')]
    })
  })

  it('exposes resolved bin dirs without the detection PATH', () => {
    const { service, appPath } = createService({
      env: mergeDetectionEnv({ PATH: '/usr/bin' }, '/Users/me', 'darwin')
    })
    seedNodeTree(path.join(appPath, 'runtime', 'node'), false)
    const bins = service.resolvedBinDirs()
    expect(bins).toContain(path.join(appPath, 'runtime', 'node', 'bin'))
    expect(bins.join(':')).not.toContain('.asdf/shims')
    expect(service.prependResolvedToEnv({}).PATH).toContain('.asdf/shims')
  })

  it('enforces the OCR official ABI pin', () => {
    const { service, appPath } = createService()
    seedNodeTree(path.join(appPath, 'runtime', 'node'), false)
    const resolved = service.resolve('node', { purpose: 'ocr' })
    expect(resolved.version).toBe(NODE_PIN)
    expect(resolved.nodeModuleVersion).toBe(NODE_MODULE_VERSION)

    const systemRoot = mkdtempSync(path.join(os.tmpdir(), 'dc-old-'))
    seedNodeTree(systemRoot, false)
    const systemService = new ToolchainService({
      appPath: mkdtempSync(path.join(os.tmpdir(), 'dc-empty-')),
      userDataDir: mkdtempSync(path.join(os.tmpdir(), 'dc-data-')),
      platform: 'darwin',
      env: { PATH: path.join(systemRoot, 'bin') },
      inspectNode: () => ({ version: 'v22.14.0', modules: 127 })
    })
    expect(() => systemService.resolve('node', { purpose: 'ocr' })).toThrow(/compatibility range/)
  })

  it('quarantines a second corrupt state without colliding with the previous file', () => {
    const { userDataDir } = createService()
    const statePath = path.join(userDataDir, 'toolchains', 'state.json')
    mkdirSync(path.dirname(statePath), { recursive: true })
    writeFileSync(statePath, '{first-corrupt')
    const first = new ToolchainService({
      appPath: mkdtempSync(path.join(os.tmpdir(), 'dc-empty-')),
      userDataDir,
      platform: 'darwin',
      env: { PATH: '' },
      inspectNode: () => ({ version: NODE_PIN, modules: NODE_MODULE_VERSION })
    })
    expect(first.getState().node.source).toBe('unconfigured')

    writeFileSync(statePath, '{second-corrupt')
    const second = new ToolchainService({
      appPath: mkdtempSync(path.join(os.tmpdir(), 'dc-empty-')),
      userDataDir,
      platform: 'darwin',
      env: { PATH: '' },
      inspectNode: () => ({ version: NODE_PIN, modules: NODE_MODULE_VERSION })
    })
    expect(second.getState().node.source).toBe('unconfigured')
    const quarantined = readdirSync(path.dirname(statePath)).filter((name) =>
      name.startsWith('state.json.corrupt.')
    )
    expect(quarantined.length).toBeGreaterThanOrEqual(2)
  })

  it('does not re-inspect a failed system Node until persist', () => {
    const systemRoot = mkdtempSync(path.join(os.tmpdir(), 'dc-sys-'))
    seedNodeTree(systemRoot, false)
    let inspections = 0
    const { service } = createService({
      env: { PATH: path.join(systemRoot, 'bin') },
      inspectNode: () => {
        inspections += 1
        return null
      }
    })

    expect(service.getState().node.source).toBe('system')
    service.getStatus()
    service.getStatus()
    expect(inspections).toBe(1)

    service.setSource('node', { source: 'system' })
    service.getStatus()
    expect(inspections).toBe(2)
  })

  it('promotes persisted unconfigured to system after login-shell PATH arrives', () => {
    const notices: Array<Array<{ kind: string; reason: string }>> = []
    const { service, userDataDir } = createService({
      env: { PATH: '' },
      onMissing: (missing) => notices.push(missing)
    })
    expect(service.getState()).toEqual({
      schemaVersion: 1,
      node: { source: 'unconfigured' },
      uv: { source: 'unconfigured' },
      cloudflared: { source: 'unconfigured' }
    })
    expect(() => service.resolve('node')).toThrow(/not configured/)
    expect(notices.at(-1)).toEqual([{ kind: 'node', reason: 'unconfigured' }])
    expect(
      JSON.parse(readFileSync(path.join(userDataDir, 'toolchains', 'state.json'), 'utf8'))
    ).toMatchObject({
      node: { source: 'unconfigured' },
      uv: { source: 'unconfigured' },
      cloudflared: { source: 'unconfigured' }
    })

    const systemRoot = mkdtempSync(path.join(os.tmpdir(), 'dc-sys-'))
    seedNodeTree(systemRoot, false)
    seedUvTree(systemRoot)
    service.updateDetectionEnv({
      PATH: `${path.join(systemRoot, 'bin')}:${systemRoot}`
    })

    expect(service.getState()).toEqual({
      schemaVersion: 1,
      node: { source: 'system' },
      uv: { source: 'system' },
      cloudflared: { source: 'unconfigured' }
    })
    expect(service.resolve('node').node).toBe(path.join(systemRoot, 'bin', 'node'))
    expect(service.getStatus().node.derived).toBe(false)
    expect(notices.at(-1)).toEqual([])
    expect(
      JSON.parse(readFileSync(path.join(userDataDir, 'toolchains', 'state.json'), 'utf8'))
    ).toMatchObject({
      node: { source: 'system' },
      uv: { source: 'system' },
      cloudflared: { source: 'unconfigured' }
    })
  })

  it('does not overwrite an explicit source when PATH arrives', () => {
    const { service, appPath } = createService({ env: { PATH: '' } })
    seedNodeTree(path.join(appPath, 'runtime', 'node'), false)
    service.setSource('node', { source: 'bundled' })

    const systemRoot = mkdtempSync(path.join(os.tmpdir(), 'dc-sys-'))
    seedNodeTree(systemRoot, false)
    seedUvTree(systemRoot)
    service.updateDetectionEnv({
      PATH: `${path.join(systemRoot, 'bin')}:${systemRoot}`
    })
    expect(service.getState().node.source).toBe('bundled')
    expect(service.getState().uv.source).toBe('system')
  })

  it('keeps a missing notice when demand exists and clearing leaves no derived source', () => {
    const notices: Array<Array<{ kind: string; reason: string }>> = []
    const { service } = createService({
      onMissing: (missing) => notices.push(missing)
    })
    service.noteDemand('node')
    service.setSource('node', { source: 'unconfigured' })
    expect(notices.at(-1)).toEqual([{ kind: 'node', reason: 'unconfigured' }])
    expect(service.getStatus().missing).toEqual([{ kind: 'node', reason: 'unconfigured' }])
  })

  it.skipIf(process.platform === 'win32')('treats a hung inspect spawn as retryable', () => {
    const script = path.join(mkdtempSync(path.join(os.tmpdir(), 'dc-hang-')), 'hang')
    writeFileSync(script, '#!/bin/sh\nsleep 1\n')
    chmodSync(script, 0o755)
    const result = inspectNodeExecutableResult(script, 40)
    expect(result.retryable).toBe(true)
    expect(result.inspection).toBeNull()
  })

  it('keeps a custom path that points inside a managed tree', () => {
    const { service, userDataDir } = createService()
    const pin = path.join(userDataDir, 'toolchains', 'node', NODE_PIN)
    const previous = path.join(userDataDir, 'toolchains', 'node', 'v22.14.0')
    seedNodeTree(pin)
    seedNodeTree(previous)
    service.setSource('node', {
      source: 'custom',
      customPath: path.join(previous, 'bin', 'node')
    })

    service.gcUnreachableTrees()
    expect(existsSync(previous)).toBe(true)
    expect(existsSync(pin)).toBe(true)
  })

  it.skipIf(process.platform === 'win32')('keeps a managed version a custom symlink uses', () => {
    const { service, userDataDir } = createService()
    const pin = path.join(userDataDir, 'toolchains', 'node', NODE_PIN)
    const previous = path.join(userDataDir, 'toolchains', 'node', 'v22.14.0')
    const customLink = path.join(userDataDir, 'custom-node')
    seedNodeTree(pin)
    seedNodeTree(previous)
    symlinkSync(path.join(previous, 'bin', 'node'), customLink)

    service.setSource('node', { source: 'custom', customPath: customLink })
    service.gcUnreachableTrees()

    expect(existsSync(previous)).toBe(true)
    expect(existsSync(customLink)).toBe(true)
  })

  it.skipIf(process.platform === 'win32')('keeps a managed entry that is a symlink', () => {
    const { service, userDataDir } = createService()
    const pin = path.join(userDataDir, 'toolchains', 'node', NODE_PIN)
    const alias = path.join(userDataDir, 'toolchains', 'node', 'v22.14.0')
    seedNodeTree(pin)
    symlinkSync(pin, alias)
    const customPath = path.join(alias, 'bin', 'node')

    service.setSource('node', { source: 'custom', customPath })
    service.gcUnreachableTrees()

    expect(existsSync(customPath)).toBe(true)
  })

  it.skipIf(process.platform === 'win32')('keeps the alias an external link goes through', () => {
    const { service, userDataDir } = createService()
    const nodeRoot = path.join(userDataDir, 'toolchains', 'node')
    const target = path.join(nodeRoot, 'v20.19.0')
    const alias = path.join(nodeRoot, 'v22.14.0')
    seedNodeTree(path.join(nodeRoot, NODE_PIN))
    seedNodeTree(target)
    symlinkSync(target, alias)
    const customLink = path.join(userDataDir, 'custom-node')
    symlinkSync(path.join(alias, 'bin', 'node'), customLink)

    service.setSource('node', { source: 'custom', customPath: customLink })
    service.gcUnreachableTrees()

    expect(existsSync(alias)).toBe(true)
    expect(existsSync(customLink)).toBe(true)
  })

  it.skipIf(process.platform === 'win32')('keeps an alias behind a directory link', () => {
    const { service, userDataDir } = createService()
    const nodeRoot = path.join(userDataDir, 'toolchains', 'node')
    const target = path.join(nodeRoot, 'v20.19.0')
    const alias = path.join(nodeRoot, 'v22.14.0')
    seedNodeTree(path.join(nodeRoot, NODE_PIN))
    seedNodeTree(target)
    symlinkSync(target, alias)
    const customDir = path.join(userDataDir, 'custom-node-dir')
    symlinkSync(alias, customDir)
    const customPath = path.join(customDir, 'bin', 'node')

    service.setSource('node', { source: 'custom', customPath })
    service.gcUnreachableTrees()

    expect(existsSync(alias)).toBe(true)
    expect(existsSync(customPath)).toBe(true)
  })

  it.skipIf(process.platform === 'win32')('keeps a version reached through a link and ..', () => {
    const { service, userDataDir } = createService()
    const nodeRoot = path.join(userDataDir, 'toolchains', 'node')
    const target = path.join(nodeRoot, 'v20.19.0')
    seedNodeTree(path.join(nodeRoot, NODE_PIN))
    seedNodeTree(target)
    const external = path.join(userDataDir, 'external')
    mkdirSync(external)
    // Written as raw link targets: `..` applies after `pivot` is resolved.
    symlinkSync('../toolchains/node/v20.19.0/bin', path.join(external, 'pivot'))
    symlinkSync('pivot/../bin/node', path.join(external, 'custom-node'))
    const customPath = path.join(external, 'custom-node')

    service.setSource('node', { source: 'custom', customPath })
    service.gcUnreachableTrees()

    expect(existsSync(target)).toBe(true)
    expect(existsSync(customPath)).toBe(true)
  })

  it.skipIf(process.platform === 'win32')('keeps a version a link passes through with ..', () => {
    const { service, userDataDir } = createService()
    const nodeRoot = path.join(userDataDir, 'toolchains', 'node')
    const passedThrough = path.join(nodeRoot, 'v22.14.0')
    seedNodeTree(path.join(nodeRoot, NODE_PIN))
    seedNodeTree(passedThrough)
    seedNodeTree(path.join(nodeRoot, 'v20.19.0'))
    const external = path.join(userDataDir, 'external')
    mkdirSync(external)
    symlinkSync(
      '../toolchains/node/v22.14.0/../v20.19.0/bin/node',
      path.join(external, 'custom-node')
    )
    const customPath = path.join(external, 'custom-node')

    service.setSource('node', { source: 'custom', customPath })
    service.gcUnreachableTrees()

    expect(existsSync(passedThrough)).toBe(true)
    expect(existsSync(customPath)).toBe(true)
  })

  it.skipIf(process.platform === 'win32')('keeps a version link followed by ..', () => {
    const { service, userDataDir } = createService()
    const nodeRoot = path.join(userDataDir, 'toolchains', 'node')
    seedNodeTree(path.join(nodeRoot, NODE_PIN))
    seedNodeTree(path.join(nodeRoot, 'v20.19.0'))
    mkdirSync(path.join(nodeRoot, 'v20.19.0', 'subdir'))
    const alias = path.join(nodeRoot, 'v21-alias')
    symlinkSync('v20.19.0/subdir', alias)
    const external = path.join(userDataDir, 'external')
    mkdirSync(external)
    symlinkSync('../toolchains/node/v21-alias/../bin/node', path.join(external, 'custom-node'))
    const customPath = path.join(external, 'custom-node')

    service.setSource('node', { source: 'custom', customPath })
    service.gcUnreachableTrees()

    expect(existsSync(alias)).toBe(true)
    expect(existsSync(customPath)).toBe(true)
  })
})

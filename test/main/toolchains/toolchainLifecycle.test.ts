import { createHash } from 'node:crypto'
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

import * as catalog from '../../../src/main/toolchains/catalog'
import { NODE_MODULE_VERSION, NODE_PIN } from '../../../src/main/toolchains/catalog'
import { ToolchainDownloadError } from '../../../src/main/toolchains/errors'
import { ToolchainService } from '../../../src/main/toolchains/service'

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

function sha256(payload: Buffer): string {
  return createHash('sha256').update(payload).digest('hex')
}

function createFetch(payload: Buffer) {
  return async (_url: string, init?: RequestInit) => {
    const range = (init?.headers as Record<string, string> | undefined)?.Range
    if (range === 'bytes=0-0') {
      return new Response(payload.subarray(0, 1), { status: 206 })
    }
    return new Response(payload, {
      status: 200,
      headers: { 'content-length': String(payload.length) }
    })
  }
}

afterEach(() => {
  ToolchainService.resetForTests()
  vi.restoreAllMocks()
})

describe('ToolchainService lifecycle', () => {
  it('installs a verified raw cloudflared binary and preserves bundled/custom selections', async () => {
    const appPath = mkdtempSync(path.join(os.tmpdir(), 'dc-app-'))
    const userDataDir = mkdtempSync(path.join(os.tmpdir(), 'dc-data-'))
    const bundled = path.join(appPath, 'runtime', 'cloudflared', 'cloudflared')
    writeExecutable(bundled)
    const payload = Buffer.from('verified-cloudflared-binary')
    vi.spyOn(catalog, 'resolveToolchainArtifact').mockReturnValue({
      ...catalog.resolveToolchainArtifact('cloudflared', 'linux', 'x64'),
      sha256: sha256(payload)
    })
    const service = new ToolchainService({
      appPath,
      userDataDir,
      platform: 'linux',
      arch: 'x64',
      env: { PATH: '' },
      fetch: createFetch(payload)
    })
    expect(service.resolve('cloudflared').cloudflared).toBe(bundled)
    await service.install('cloudflared')
    expect(service.getStatus().cloudflared).toMatchObject({
      availability: 'ready',
      selection: { source: 'managed' }
    })
    expect(readFileSync(service.resolve('cloudflared').cloudflared)).toEqual(payload)
    service.setSource('cloudflared', { source: 'custom', customPath: bundled })
    expect(service.resolve('cloudflared').source).toBe('custom')
    service.revert('cloudflared')
    expect(service.resolve('cloudflared').source).toBe('bundled')
    const reloaded = new ToolchainService({
      appPath,
      userDataDir,
      platform: 'linux',
      env: { PATH: '' }
    })
    expect(reloaded.getState().cloudflared.source).toBe('bundled')
  })

  it('reverts uv to the bundled seed and does not auto-pick system Node', () => {
    const appPath = mkdtempSync(path.join(os.tmpdir(), 'dc-app-'))
    const userDataDir = mkdtempSync(path.join(os.tmpdir(), 'dc-data-'))
    seedUvTree(path.join(appPath, 'runtime', 'uv'))
    const service = new ToolchainService({
      appPath,
      userDataDir,
      platform: 'darwin',
      env: { PATH: '' },
      inspectNode: () => ({ version: NODE_PIN, modules: NODE_MODULE_VERSION })
    })

    service.setSource('uv', { source: 'managed', version: '0.9.18' })
    expect(service.revert('uv').uv.source).toBe('bundled')
    expect(service.revert('node').node.source).toBe('unconfigured')
    expect(service.getStatus().node.derived).toBe(false)
    expect(
      JSON.parse(readFileSync(path.join(userDataDir, 'toolchains', 'state.json'), 'utf8')).node
    ).toEqual({ source: 'unconfigured', explicit: true })

    seedNodeTree(path.join(appPath, 'runtime', 'node'), false)
    const reloaded = new ToolchainService({
      appPath,
      userDataDir,
      platform: 'darwin',
      env: { PATH: '' },
      inspectNode: () => ({ version: NODE_PIN, modules: NODE_MODULE_VERSION })
    })
    expect(reloaded.getState().node.source).toBe('unconfigured')
    expect(reloaded.getStatus().node.derived).toBe(false)
  })

  it('repairs a managed tree without rewriting a system source', async () => {
    const appPath = mkdtempSync(path.join(os.tmpdir(), 'dc-app-'))
    const userDataDir = mkdtempSync(path.join(os.tmpdir(), 'dc-data-'))
    const systemRoot = mkdtempSync(path.join(os.tmpdir(), 'dc-sys-'))
    seedNodeTree(systemRoot, false)
    const payload = Buffer.from('repair-node-archive')
    const artifact = {
      ...catalog.resolveToolchainArtifact('node', 'darwin', 'arm64'),
      sha256: sha256(payload)
    }
    vi.spyOn(catalog, 'resolveToolchainArtifact').mockReturnValue(artifact)
    const service = new ToolchainService({
      appPath,
      userDataDir,
      platform: 'darwin',
      arch: 'arm64',
      env: { PATH: path.join(systemRoot, 'bin') },
      inspectNode: () => ({ version: NODE_PIN, modules: NODE_MODULE_VERSION }),
      fetch: createFetch(payload),
      extractArchive: async (_archive, destDir) => {
        seedNodeTree(destDir, true)
      }
    })

    expect(service.getState().node.source).toBe('system')
    await expect(service.repair('node')).rejects.toMatchObject({ reason: 'path_invalid' })
    expect(service.getState().node.source).toBe('system')

    await service.install('node')
    expect(service.getState().node).toEqual({ source: 'managed', version: NODE_PIN })
    vi.mocked(catalog.resolveToolchainArtifact).mockReturnValue({
      ...artifact,
      version: 'v24.19.0'
    })
    await service.repair('node')
    expect(service.getState().node).toEqual({ source: 'managed', version: 'v24.19.0' })
  })

  it('retries extract from a verified archive without re-downloading', async () => {
    const appPath = mkdtempSync(path.join(os.tmpdir(), 'dc-app-'))
    const userDataDir = mkdtempSync(path.join(os.tmpdir(), 'dc-data-'))
    const payload = Buffer.from('retry-node-archive-bytes')
    let downloads = 0
    let extracts = 0
    vi.spyOn(catalog, 'resolveToolchainArtifact').mockReturnValue({
      ...catalog.resolveToolchainArtifact('node', 'darwin', 'arm64'),
      sha256: sha256(payload)
    })
    const service = new ToolchainService({
      appPath,
      userDataDir,
      platform: 'darwin',
      arch: 'arm64',
      env: { PATH: '' },
      inspectNode: () => ({ version: NODE_PIN, modules: NODE_MODULE_VERSION }),
      fetch: async (url, init) => {
        const range = (init?.headers as Record<string, string> | undefined)?.Range
        if (range !== 'bytes=0-0') downloads += 1
        return createFetch(payload)(url, init)
      },
      extractArchive: async (_archive, destDir) => {
        extracts += 1
        if (extracts === 1) throw new Error('extract exploded')
        seedNodeTree(destDir, true)
      }
    })

    await expect(service.install('node')).rejects.toBeInstanceOf(ToolchainDownloadError)
    await service.install('node')
    expect(downloads).toBe(1)
    expect(extracts).toBe(2)
    expect(service.getState().node).toEqual({ source: 'managed', version: NODE_PIN })
  })

  it('does not activate a cancelled install after download', async () => {
    const appPath = mkdtempSync(path.join(os.tmpdir(), 'dc-app-'))
    const userDataDir = mkdtempSync(path.join(os.tmpdir(), 'dc-data-'))
    seedNodeTree(path.join(appPath, 'runtime', 'node'), false)
    const payload = Buffer.from('cancel-after-download')
    vi.spyOn(catalog, 'resolveToolchainArtifact').mockReturnValue({
      ...catalog.resolveToolchainArtifact('node', 'darwin', 'arm64'),
      sha256: sha256(payload)
    })
    let releaseExtract: (() => void) | undefined
    let markExtractStarted: () => void = () => undefined
    const started = new Promise<void>((resolve) => {
      markExtractStarted = resolve
    })
    const service = new ToolchainService({
      appPath,
      userDataDir,
      platform: 'darwin',
      arch: 'arm64',
      env: { PATH: '' },
      inspectNode: () => ({ version: NODE_PIN, modules: NODE_MODULE_VERSION }),
      fetch: createFetch(payload),
      extractArchive: async (_archive, destDir) => {
        markExtractStarted()
        await new Promise<void>((resolve) => {
          releaseExtract = resolve
        })
        seedNodeTree(destDir, true)
      }
    })

    const installPromise = service.install('node')
    await started
    expect(service.cancelInstall('node')).toBe(true)
    releaseExtract?.()
    await expect(installPromise).rejects.toMatchObject({ reason: 'cancelled' })
    expect(service.getState().node.source).toBe('bundled')
    expect(service.getStatus().node.install).toBeNull()
    expect(service.cancelInstall('node')).toBe(false)
    expect(
      existsSync(path.join(userDataDir, 'toolchains', 'download', `node-${NODE_PIN}`, 'extract'))
    ).toBe(false)
  })
})

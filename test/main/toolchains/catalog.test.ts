import { afterEach, describe, expect, it, vi } from 'vitest'
import runtimeVersions from '../../../resources/runtime-versions.json'

import {
  isNodeVersionInCompatRange,
  resolveToolchainArtifact
} from '../../../src/main/toolchains/catalog'

describe('toolchain catalog', () => {
  afterEach(() => vi.restoreAllMocks())

  it.each(['node', 'uv', 'cloudflared'] as const)(
    'rejects %s metadata belonging to another release',
    (kind) => {
      vi.spyOn(runtimeVersions.artifactVersions, kind, 'get').mockReturnValue('0.0.0')
      expect(() => resolveToolchainArtifact(kind, 'linux', 'x64')).toThrow(
        /has no official artifact/
      )
    }
  )

  it.each([
    ['24.20.9', false],
    ['v24.22.1', true],
    ['24.22.0', false],
    ['24.22.2', true],
    ['25.0.0', false]
  ])('requires the patched Node 24 line for %s', (version, compatible) => {
    expect(isNodeVersionInCompatRange(version)).toBe(compatible)
  })

  it.each(['node', 'uv'] as const)('rejects unsupported %s targets', (kind) => {
    for (const [platform, arch] of [
      ['freebsd', 'x64'],
      ['linux', 'ia32']
    ] as const) {
      expect(() => resolveToolchainArtifact(kind, platform, arch)).toThrow(
        /has no official artifact/
      )
    }
  })

  it.each(['', 'not-a-checksum'])('rejects incomplete archive metadata (%s)', (checksum) => {
    vi.spyOn(runtimeVersions.nodeArtifacts, 'win32-arm64', 'get').mockReturnValue({
      ...runtimeVersions.nodeArtifacts['win32-arm64'],
      archiveSha256: checksum
    })
    expect(() => resolveToolchainArtifact('node', 'win32', 'arm64')).toThrow(
      /has no official artifact/
    )
  })
})

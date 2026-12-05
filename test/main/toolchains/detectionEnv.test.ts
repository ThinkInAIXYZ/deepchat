import { mkdirSync, mkdtempSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { describe, expect, it, vi } from 'vitest'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

import { defaultDetectionPaths } from '../../../src/main/toolchains/detectionEnv'

describe('detectionEnv', () => {
  it('adds Homebrew and version-manager bins on macOS', () => {
    const paths = defaultDetectionPaths('/Users/demo', 'darwin')
    expect(paths).toContain('/opt/homebrew/bin')
    expect(paths).toContain('/Users/demo/.volta/bin')
    expect(paths).toContain('/Users/demo/.fnm/current/bin')
    expect(paths).toContain('/Users/demo/.asdf/shims')
    expect(paths).toContain('/Users/demo/.nvm/current/bin')
  })

  it('adds existing nvm version bins from the home directory', () => {
    const homeDir = mkdtempSync(path.join(os.tmpdir(), 'dc-nvm-'))
    const newestBin = path.join(homeDir, '.nvm', 'versions', 'node', 'v24.18.0', 'bin')
    const oldestBin = path.join(homeDir, '.nvm', 'versions', 'node', 'v9.0.0', 'bin')
    mkdirSync(newestBin, { recursive: true })
    mkdirSync(oldestBin, { recursive: true })
    const paths = defaultDetectionPaths(homeDir, 'darwin')
    expect(paths).toContain(path.join(homeDir, '.nvm', 'current', 'bin'))
    expect(paths.indexOf(newestBin)).toBeLessThan(paths.indexOf(oldestBin))
  })
})

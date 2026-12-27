import * as fs from 'node:fs'
import * as os from 'node:os'
import * as path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { parse } from 'yaml'
import {
  assertAssembledComputerUseHelper,
  assertComputerUseHelperReady,
  getRequiredComputerUseHelperSpec,
  parsePackageArgs
} from '../../../scripts/package-nsh.mjs'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

const tempDirs: string[] = []

afterEach(() => {
  while (tempDirs.length > 0) {
    fs.rmSync(tempDirs.pop()!, { recursive: true, force: true })
  }
})

function writeFileRecursive(filePath: string, content: string): void {
  fs.mkdirSync(path.dirname(filePath), { recursive: true })
  fs.writeFileSync(filePath, content, 'utf8')
}

describe('package-nsh computer-use helper guards', () => {
  it('enforces helpers by default and supports explicit --require-helpers / --allow-missing-helpers flags', () => {
    expect(parsePackageArgs(['--target', 'macos', '--arch', 'arm64'])).toMatchObject({
      target: 'macos',
      arch: 'arm64',
      requireHelpers: true,
      allowMissingHelpers: false
    })
    expect(
      parsePackageArgs(['--target', 'macos', '--arch', 'arm64', '--allow-missing-helpers'])
    ).toMatchObject({
      requireHelpers: false,
      allowMissingHelpers: true
    })
    expect(
      parsePackageArgs([
        '--target',
        'macos',
        '--arch',
        'arm64',
        '--allow-missing-helpers',
        '--require-helpers'
      ])
    ).toMatchObject({
      requireHelpers: true,
      allowMissingHelpers: false
    })
  })

  it('resolves required computer-use helper specs for supported targets and skips linux/arm64', () => {
    expect(getRequiredComputerUseHelperSpec('macos', 'arm64')?.pluginName).toBe('freefall')
    expect(getRequiredComputerUseHelperSpec('macos', 'x64')?.pluginName).toBe('freefall')
    expect(getRequiredComputerUseHelperSpec('windows', 'x64')?.pluginName).toBe('cua')
    expect(getRequiredComputerUseHelperSpec('windows', 'arm64')?.pluginName).toBe('cua')
    expect(getRequiredComputerUseHelperSpec('linux', 'x64')?.pluginName).toBe('cua')
    expect(getRequiredComputerUseHelperSpec('linux', 'arm64')).toBeNull()
  })

  it('fails closed when target helper binary or tool-catalog.json is missing or invalid', () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-pkg-helper-'))
    tempDirs.push(root)

    writeFileRecursive(path.join(root, 'plugins', 'freefall', 'plugin.json'), '{"id":"freefall"}\n')
    expect(() =>
      assertComputerUseHelperReady({ target: 'macos', arch: 'arm64' }, root)
    ).toThrow(/Missing computer-use helper binary[\s\S]*Missing tool catalog/)

    const freefallBin = path.join(
      root,
      'plugins',
      'freefall',
      'runtime',
      'darwin',
      'arm64',
      'DeepChat Freefall.app',
      'Contents',
      'MacOS',
      'deepchat-freefall'
    )
    const freefallCatalog = path.join(
      root,
      'plugins',
      'freefall',
      'runtime',
      'darwin',
      'arm64',
      'tool-catalog.json'
    )
    writeFileRecursive(freefallBin, 'stub-binary')
    writeFileRecursive(freefallCatalog, JSON.stringify({ version: '1.0.0', tools: [] }))
    expect(() =>
      assertComputerUseHelperReady({ target: 'macos', arch: 'arm64' }, root)
    ).toThrow(/Invalid or empty tool catalog/)

    writeFileRecursive(
      freefallCatalog,
      JSON.stringify({ version: '1.0.0', tools: [{ name: 'click' }] })
    )
    expect(assertComputerUseHelperReady({ target: 'macos', arch: 'arm64' }, root)).toMatchObject({
      required: true
    })

    // Windows / Linux x64 require CUA helper + catalog; Linux arm64 does not.
    expect(() =>
      assertComputerUseHelperReady({ target: 'windows', arch: 'x64' }, root)
    ).toThrow(/cua-driver\.exe/)
    expect(() =>
      assertComputerUseHelperReady({ target: 'linux', arch: 'x64' }, root)
    ).toThrow(/cua-driver/)
    expect(assertComputerUseHelperReady({ target: 'linux', arch: 'arm64' }, root)).toEqual({
      required: false,
      spec: null
    })
  })

  it('verifies assembled core plugin helper, catalog, and macOS Contents/Helpers app bundle', () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-pkg-assembled-'))
    tempDirs.push(root)
    const appBundle = path.join(root, 'DeepChat.app')
    const coreDir = path.join(appBundle, 'Contents', 'Resources', 'core')

    writeFileRecursive(
      path.join(
        coreDir,
        'plugins',
        'freefall',
        'runtime',
        'darwin',
        'arm64',
        'DeepChat Freefall.app',
        'Contents',
        'MacOS',
        'deepchat-freefall'
      ),
      'stub-binary'
    )
    writeFileRecursive(
      path.join(coreDir, 'plugins', 'freefall', 'runtime', 'darwin', 'arm64', 'tool-catalog.json'),
      JSON.stringify({ version: '1.0.0', tools: [{ name: 'click' }] })
    )

    expect(() =>
      assertAssembledComputerUseHelper(coreDir, { target: 'macos', arch: 'arm64' }, appBundle)
    ).toThrow(/Contents\/Helpers\/DeepChat Freefall\.app|missing helper app binary/)

    writeFileRecursive(
      path.join(
        appBundle,
        'Contents',
        'Helpers',
        'DeepChat Freefall.app',
        'Contents',
        'MacOS',
        'deepchat-freefall'
      ),
      'stub-binary'
    )
    expect(
      assertAssembledComputerUseHelper(coreDir, { target: 'macos', arch: 'arm64' }, appBundle)
    ).toMatchObject({ required: true })
  })

  it('builds target computer-use helpers and passes --require-helpers in nsh-release.yml', () => {
    const workflowPath = path.join(process.cwd(), '.github', 'workflows', 'nsh-release.yml')
    const workflow = parse(fs.readFileSync(workflowPath, 'utf8')) as {
      jobs: Record<string, { steps?: Array<{ name?: string; if?: string; run?: string }> }>
    }

    const macSteps = workflow.jobs['package-macos'].steps ?? []
    const macBuildIdx = macSteps.findIndex((s) =>
      s.run?.includes('plugin:bundle -- --name freefall --platform darwin')
    )
    const macPkgIdx = macSteps.findIndex((s) => s.run?.includes('scripts/package-nsh.mjs'))
    expect(macBuildIdx).toBeGreaterThan(-1)
    expect(macBuildIdx).toBeLessThan(macPkgIdx)
    expect(macSteps[macPkgIdx].run).toContain('--require-helpers')

    const winSteps = workflow.jobs['package-windows'].steps ?? []
    const winBuildIdx = winSteps.findIndex((s) =>
      s.run?.includes('plugin:bundle -- --name cua --platform win32')
    )
    const winPkgIdx = winSteps.findIndex((s) => s.run?.includes('scripts/package-nsh.mjs'))
    expect(winBuildIdx).toBeGreaterThan(-1)
    expect(winBuildIdx).toBeLessThan(winPkgIdx)
    expect(winSteps[winPkgIdx].run).toContain('--require-helpers')

    const linuxSteps = workflow.jobs['package-linux'].steps ?? []
    const linuxBuildIdx = linuxSteps.findIndex((s) =>
      s.run?.includes('plugin:bundle -- --name cua --platform linux')
    )
    const linuxPkgIdx = linuxSteps.findIndex((s) => s.run?.includes('scripts/package-nsh.mjs'))
    expect(linuxBuildIdx).toBeGreaterThan(-1)
    expect(linuxSteps[linuxBuildIdx].if).toBe("matrix.arch == 'x64'")
    expect(linuxBuildIdx).toBeLessThan(linuxPkgIdx)
    expect(linuxSteps[linuxPkgIdx].run).toContain('--require-helpers')
  })
})

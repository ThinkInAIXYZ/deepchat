import { execFileSync, spawnSync } from 'node:child_process'
import {
  cp, mkdir, mkdtemp, readFile, rename, rm, stat, symlink, writeFile
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

import { Client } from '@modelcontextprotocol/client'
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio'
import { parsePluginToolCatalogJson } from '@/plugin/toolCatalog'

async function loadBuildRuntime() {
  return (await import('../../../scripts/build-freefall-plugin-runtime.mjs')) as {
    darwinHelperAppDirName: string
    darwinHelperBinaryName: string
    darwinHelperBundleIdentifier: string
    enforceDarwinLoadPathContract: (
      executable: string,
      options: {
        inspectExecutable: (targetPath: string) => {
          rpaths: string[]
          linkedLibraries: string[]
        }
        inspectArchitectures: (targetPath: string) => string[]
        ensureToolAvailable?: (command: string, args: string[]) => void
        runCommand: (command: string, args: string[]) => void
        enforceSlice?: (
          slicePath: string,
          initialInspection?: {
            rpaths: string[]
            linkedLibraries: string[]
          }
        ) => { removedRpaths: string[] }
        makeTemporaryDirectory?: (prefix: string) => string
        readMode?: (targetPath: string) => number
        applyMode?: (targetPath: string, mode: number) => void
        replaceFile?: (sourcePath: string, targetPath: string) => void
        removeTemporaryDirectory?: (targetPath: string) => void
      }
    ) => { removedRpaths: string[] }
    buildDarwinRuntime: (outputDir: string, arch: string) => Promise<string>
    validateDarwinRuntime: (options?: {
      targetPluginDir?: string
      targetArch?: string
      purpose?: string
    }) => Promise<{ target: string }>
  }
}

describe('build-freefall-plugin-runtime', () => {
  let tempRoot: string

  beforeEach(async () => {
    vi.resetModules()
    tempRoot = await mkdtemp(path.join(os.tmpdir(), 'deepchat-freefall-build-test-'))
  })

  afterEach(async () => {
    await rm(tempRoot, { recursive: true, force: true })
  })

  it.runIf(process.platform === 'darwin')(
    'builds a matching macOS catalog and rejects unbound or stale input over stdio',
    async () => {
      const runtime = await loadBuildRuntime()
      const version = await runtime.buildDarwinRuntime(tempRoot, process.arch)
      const contents = path.join(tempRoot, runtime.darwinHelperAppDirName, 'Contents')
      const command = path.join(contents, 'MacOS', runtime.darwinHelperBinaryName)
      const plist = await readFile(path.join(contents, 'Info.plist'), 'utf8')
      expect(plist).toContain(runtime.darwinHelperBundleIdentifier)
      expect(plist).toContain('<key>LSMinimumSystemVersion</key><string>14.0</string>')
      const catalogPath = path.join(tempRoot, 'tool-catalog.json')
      const { generateComputerUseToolCatalog } = await import(
        '../../../scripts/computer-use-runtime-build.mjs'
      )
      await generateComputerUseToolCatalog(command, catalogPath, version)
      const catalog = parsePluginToolCatalogJson(await readFile(catalogPath, 'utf8'), catalogPath)
      const legacyOwner = spawnSync(command, ['mcp', '--embedded'], {
        env: { DEEPCHAT_PLUGIN_ID: 'com.deepchat.plugins.cua' },
        timeout: 5000
      })
      expect(legacyOwner.status).toBe(64)
      const client = new Client({ name: 'deepchat-test', version: '1' })
      try {
        await client.connect(new StdioClientTransport({
          command,
          args: ['mcp', '--embedded'],
          env: { DEEPCHAT_PLUGIN_ID: 'com.deepchat.plugins.freefall' }
        }))
        expect((await client.listTools()).tools).toEqual(catalog.tools)
        const check = await client.callTool({ name: 'check_permissions', arguments: { prompt: false } })
        expect(check.structuredContent).toMatchObject({
          accessibility: expect.any(Boolean),
          screen_recording: expect.any(Boolean),
          input_monitoring: expect.any(Boolean)
        })
        const click = {
          name: 'click',
          arguments: { pid: 1, window_id: 2, x: 10, y: 10, snapshot_id: 's00000000' }
        }
        const scope = { 'deepchat.dev/scope': '0'.repeat(64) }
        expect(await client.callTool(click)).toMatchObject({
          isError: true, content: [{ text: expect.stringContaining('(invalid)') }]
        })
        expect(await client.callTool({ ...click, _meta: scope })).toMatchObject({
          isError: true, content: [{ text: expect.stringContaining('(staleSnapshot). No input was posted.') }]
        })
        expect(await client.callTool({
          ...click, arguments: { ...click.arguments, _meta: scope }
        })).toMatchObject({ isError: true })
        await expect(
          client.callTool({
            name: 'type_text',
            arguments: {
              pid: 1,
              window_id: 2,
              snapshot_id: 's00000000',
              text: 'a'.repeat(70_000)
            },
            _meta: scope
          })
        ).rejects.toMatchObject({
          code: -32600,
          message: expect.stringContaining('Request exceeds maximum size')
        })
      } finally {
        await client.close()
      }
      // Preserve the same request ID on either side of the request-size limit.
      const longId = 'x'.repeat(4095)
      const ping = { jsonrpc: '2.0', method: 'ping', id: longId }
      const oversizedLines = [
        `{"jsonrpc":"2.0","params":{"text":"${'a'.repeat(70_000)}"},"\\u0069d":"escaped-id"}`,
        JSON.stringify({ ...ping, params: { text: 'a'.repeat(70_000) } })
      ]
      const invalidRequests = [
        '[]',
        '"valid JSON string"',
        ...['true', 'null', '1.5', '12345678901234567.1'].map(
          (id) => `{"jsonrpc":"2.0","id":${id},"method":"ping"}`
        )
      ]
      const lines = [
        JSON.stringify(ping),
        ...oversizedLines,
        '{',
        ...invalidRequests,
        '{"jsonrpc":"2.0","method":"notifications/initialized"}',
        '{"jsonrpc":"2.0","method":"ping","id":0}'
      ]
      const rawOutput = execFileSync(command, ['mcp', '--embedded'], {
        input: `${lines.join('\n')}\n`,
        encoding: 'utf8',
        env: { ...process.env, DEEPCHAT_PLUGIN_ID: 'com.deepchat.plugins.freefall' }
      })
      const responses = rawOutput
        .trim()
        .split('\n')
        .map((line) => JSON.parse(line) as { id: unknown; error?: { code: number } })
      expect(responses).toMatchObject([
        { id: longId, result: {} },
        { id: 'escaped-id', error: { code: -32600 } },
        { id: longId, error: { code: -32600 } },
        { id: null, error: { code: -32700 } },
        ...invalidRequests.map(() => ({ id: null, error: { code: -32600 } })),
        { id: 0, result: {} }
      ])
    },
    90000
  )

  const buildArgs = ['scripts/build-freefall-plugin-runtime.mjs', '--dev']

  async function buildDevPlugin() {
    const pluginCopy = path.join(tempRoot, 'freefall-plugin')
    const source = path.resolve('plugins/freefall')
    await cp(source, pluginCopy, {
      recursive: true,
      filter: (filename) => filename !== path.join(source, 'runtime')
    })
    const env = { ...process.env, DEEPCHAT_FREEFALL_PLUGIN_DIR: pluginCopy }
    const runtimeDir = path.join(pluginCopy, 'runtime', 'darwin', process.arch)
    execFileSync(process.execPath, buildArgs, { env })
    return { env, pluginCopy, runtimeDir }
  }

  it.runIf(process.platform === 'darwin')(
    'reuses matching Swift inputs and preserves the current runtime when a rebuild fails',
    async () => {
      const { env, pluginCopy, runtimeDir } = await buildDevPlugin()
      const fingerprintPath = `${runtimeDir}.dev.sha256`
      const fingerprint = await readFile(fingerprintPath, 'utf8')
      const originalInode = (await stat(runtimeDir)).ino
      const manifestPath = path.join(pluginCopy, 'plugin.json')
      const manifest = await readFile(manifestPath, 'utf8')
      await writeFile(manifestPath, manifest.replace('"hotkey": "ask"', '"hot_key": "ask"'))
      const invalid = spawnSync(process.execPath, buildArgs, { env, encoding: 'utf8' })
      expect(invalid.status).toBe(1)
      expect(invalid.stderr).toMatch(/policy\/catalog mismatch/i)
      expect((await stat(runtimeDir)).ino).toBe(originalInode)
      expect(await readFile(fingerprintPath, 'utf8')).toBe(fingerprint)
      await writeFile(manifestPath, manifest)

      const sources = path.join(pluginCopy, 'build', 'macos')
      const linkedSource = path.join(sources, 'Linked.swift')
      const externalSource = path.join(tempRoot, 'External.swift')
      await writeFile(externalSource, '// external\n')
      await symlink(externalSource, linkedSource)
      const linked = spawnSync(process.execPath, buildArgs, { env, encoding: 'utf8' })
      expect(linked.status).toBe(1)
      expect(linked.stderr).toMatch(/regular Swift source file.*Linked\.swift/)
      await rm(linkedSource)
      execFileSync(process.execPath, buildArgs, { env })
      expect((await stat(runtimeDir)).ino).toBe(originalInode)

      // Save a different source after fingerprinting, immediately before the real compiler runs.
      const editedSource = path.join(sources, 'Edited.swift')
      const saved = '// saved before the build\n'
      await writeFile(editedSource, saved)
      await writeFile(path.join(tempRoot, 'xcrun'), [
        '#!/bin/sh',
        'echo "#error(\\"saved during compilation\\")" > "$EDITED_SOURCE"',
        'exec /usr/bin/xcrun "$@"'
      ].join('\n'), { mode: 0o755 })
      execFileSync(process.execPath, buildArgs, {
        env: { ...env, EDITED_SOURCE: editedSource, PATH: `${tempRoot}:${process.env.PATH}` }
      })
      expect(await readFile(editedSource, 'utf8')).toContain('#error')
      expect(await readFile(fingerprintPath, 'utf8')).not.toBe(fingerprint)
      const rebuiltInode = (await stat(runtimeDir)).ino
      expect(rebuiltInode).not.toBe(originalInode)
      await writeFile(editedSource, saved)
      execFileSync(process.execPath, buildArgs, { env })
      expect((await stat(runtimeDir)).ino).toBe(rebuiltInode)

      // Force the last publication rename to fail after the replacement runtime is in place.
      await rename(fingerprintPath, `${fingerprintPath}.saved`)
      await mkdir(fingerprintPath)
      const failedPublish = spawnSync(process.execPath, buildArgs, { env, encoding: 'utf8' })
      expect(failedPublish.status).toBe(1)
      expect(failedPublish.stderr).toMatch(/EISDIR/)
      expect((await stat(runtimeDir)).ino).toBe(rebuiltInode)
    },
    180000
  )

  it.runIf(process.platform === 'darwin')(
    'rebuilds cached darwin --dev runtime when integrity, files, or signature are tampered',
    async () => {
      const runtime = await loadBuildRuntime()
      const { env, pluginCopy, runtimeDir } = await buildDevPlugin()
      const helperApp = path.join(runtimeDir, runtime.darwinHelperAppDirName)
      const catalogPath = path.join(runtimeDir, 'tool-catalog.json')
      await expect(
        runtime.validateDarwinRuntime({ targetPluginDir: pluginCopy, targetArch: process.arch })
      ).resolves.toMatchObject({ target: `darwin/${process.arch}` })

      // Extra unexpected file (including .DS_Store) in runtime must fail validation and trigger rebuild.
      const extraFile = path.join(runtimeDir, '.DS_Store')
      await writeFile(extraFile, 'finder-metadata')
      await expect(
        runtime.validateDarwinRuntime({
          targetPluginDir: pluginCopy,
          targetArch: process.arch
        })
      ).rejects.toThrow(/integrity descriptor mismatch/i)

      execFileSync(process.execPath, buildArgs, { env })
      await expect(readFile(extraFile, 'utf8')).rejects.toThrow()

      // Tampered catalog content must fail validation.
      const originalCatalog = await readFile(catalogPath, 'utf8')
      await writeFile(catalogPath, `${originalCatalog}\n`)
      await expect(
        runtime.validateDarwinRuntime({
          targetPluginDir: pluginCopy,
          targetArch: process.arch
        })
      ).rejects.toThrow(/integrity descriptor mismatch/i)
      await writeFile(catalogPath, originalCatalog)

      // Stripped signature with updated descriptor hashes must fail codesign verification specifically.
      execFileSync('/usr/bin/codesign', ['--remove-signature', helperApp])
      const { writeComputerUseRuntimeIntegrityDescriptor } = (await import(
        '../../../scripts/package-plugin.mjs'
      )) as {
        writeComputerUseRuntimeIntegrityDescriptor: (
          dir: string,
          args: { targetPlatform: string; targetArch: string; purpose: string }
        ) => unknown
      }
      writeComputerUseRuntimeIntegrityDescriptor(pluginCopy, {
        targetPlatform: 'darwin',
        targetArch: process.arch,
        purpose: 'verification'
      })
      await expect(
        runtime.validateDarwinRuntime({
          targetPluginDir: pluginCopy,
          targetArch: process.arch
        })
      ).rejects.toThrow(/codesign|not signed/i)
    },
    180000
  )

  it.runIf(process.platform === 'darwin')(
    'rejects ambiguous keyboard targets, unsafe releases and oversized graphemes',
    () => {
      const executable = path.join(tempRoot, 'freefall-input-checks')
      execFileSync('xcrun', [
        '--sdk', 'macosx', 'swiftc', '-parse-as-library',
        '-target', `${process.arch === 'arm64' ? 'arm64' : 'x86_64'}-apple-macosx14.0`,
        'plugins/freefall/build/macos/AgentCursor.swift',
        'plugins/freefall/build/macos/ComputerInput.swift',
        'plugins/freefall/build/macos/ComputerWindow.swift',
        'plugins/freefall/build/macos/ComputerTools.swift',
        'test/main/scripts/fixtures/FreefallInputChecks.swift',
        '-o', executable
      ])
      execFileSync(executable)
    },
    90000
  )

  it('removes duplicate build-machine RPATHs before signing', async () => {
    const { enforceDarwinLoadPathContract } = await loadBuildRuntime()
    const executable = path.join(tempRoot, 'deepchat-freefall')
    const xcodeRpath =
      '/Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/lib/swift/macosx'
    const inspectExecutable = vi
      .fn()
      .mockReturnValueOnce({
        rpaths: ['/usr/lib/swift', xcodeRpath, xcodeRpath],
        linkedLibraries: [
          '/System/Library/Frameworks/AppKit.framework/Versions/C/AppKit',
          '@rpath/libswiftCore.dylib'
        ]
      })
      .mockReturnValueOnce({
        rpaths: ['/usr/lib/swift'],
        linkedLibraries: [
          '/System/Library/Frameworks/AppKit.framework/Versions/C/AppKit',
          '@rpath/libswiftCore.dylib'
        ]
      })
    const runCommand = vi.fn()
    const ensureToolAvailable = vi.fn()

    expect(
      enforceDarwinLoadPathContract(executable, {
        inspectExecutable,
        inspectArchitectures: () => ['arm64'],
        ensureToolAvailable,
        runCommand
      })
    ).toEqual({ removedRpaths: [xcodeRpath] })
    expect(ensureToolAvailable).toHaveBeenCalledWith('/usr/bin/install_name_tool', [
      '-help'
    ])
    expect(ensureToolAvailable).toHaveBeenCalledWith('/usr/bin/lipo', [
      '-info',
      process.execPath
    ])
    expect(runCommand).toHaveBeenCalledTimes(1)
    expect(runCommand).toHaveBeenCalledWith('/usr/bin/install_name_tool', [
      '-delete_rpath',
      xcodeRpath,
      executable
    ])
  })

  it('sanitizes asymmetric universal RPATHs one architecture at a time', async () => {
    const { enforceDarwinLoadPathContract } = await loadBuildRuntime()
    const executable = path.join(tempRoot, 'deepchat-freefall')
    const temporaryDirectory = path.join(tempRoot, 'load-path-slices')
    const x64Slice = path.join(temporaryDirectory, 'x86_64-deepchat-freefall')
    const arm64Slice = path.join(temporaryDirectory, 'arm64-deepchat-freefall')
    const rebuiltExecutable = path.join(temporaryDirectory, 'deepchat-freefall')
    const runCommand = vi.fn()
    const enforceSlice = vi.fn((slicePath: string) => ({
      removedRpaths: [
        slicePath === x64Slice
          ? '/Applications/Xcode-x64.app/usr/lib/swift'
          : '/Applications/Xcode-arm64.app/usr/lib/swift'
      ]
    }))
    const applyMode = vi.fn()
    const replaceFile = vi.fn()
    const removeTemporaryDirectory = vi.fn()

    expect(
      enforceDarwinLoadPathContract(executable, {
        inspectExecutable: (targetPath: string) => ({
          rpaths:
            targetPath === executable
              ? ['/Applications/Xcode.app/usr/lib/swift']
              : ['/usr/lib/swift'],
          linkedLibraries: ['/usr/lib/libSystem.B.dylib']
        }),
        inspectArchitectures: () => ['x86_64', 'arm64'],
        ensureToolAvailable: vi.fn(),
        runCommand,
        enforceSlice,
        makeTemporaryDirectory: () => temporaryDirectory,
        readMode: () => 0o100755,
        applyMode,
        replaceFile,
        removeTemporaryDirectory
      })
    ).toEqual({
      removedRpaths: [
        '/Applications/Xcode-x64.app/usr/lib/swift',
        '/Applications/Xcode-arm64.app/usr/lib/swift'
      ]
    })
    expect(runCommand).toHaveBeenNthCalledWith(1, '/usr/bin/lipo', [
      '-thin',
      'x86_64',
      executable,
      '-output',
      x64Slice
    ])
    expect(runCommand).toHaveBeenNthCalledWith(2, '/usr/bin/lipo', [
      '-thin',
      'arm64',
      executable,
      '-output',
      arm64Slice
    ])
    expect(runCommand).toHaveBeenNthCalledWith(3, '/usr/bin/lipo', [
      '-create',
      x64Slice,
      arm64Slice,
      '-output',
      rebuiltExecutable
    ])
    expect(enforceSlice).toHaveBeenCalledTimes(2)
    expect(applyMode).toHaveBeenCalledWith(rebuiltExecutable, 0o755)
    expect(replaceFile).toHaveBeenCalledWith(rebuiltExecutable, executable)
    expect(removeTemporaryDirectory).toHaveBeenCalledWith(temporaryDirectory)
  })

  it('rejects a universal rebuild that loses an architecture', async () => {
    const { enforceDarwinLoadPathContract } = await loadBuildRuntime()
    const executable = path.join(tempRoot, 'deepchat-freefall')
    const temporaryDirectory = path.join(tempRoot, 'load-path-slices')
    const rebuiltExecutable = path.join(temporaryDirectory, 'deepchat-freefall')
    const replaceFile = vi.fn()
    const removeTemporaryDirectory = vi.fn()

    expect(() =>
      enforceDarwinLoadPathContract(executable, {
        inspectExecutable: (targetPath: string) => ({
          rpaths:
            targetPath === executable
              ? ['/Applications/Xcode.app/usr/lib/swift']
              : ['/usr/lib/swift'],
          linkedLibraries: ['/usr/lib/libSystem.B.dylib']
        }),
        inspectArchitectures: (targetPath: string) =>
          targetPath === rebuiltExecutable ? ['arm64'] : ['x86_64', 'arm64'],
        ensureToolAvailable: vi.fn(),
        runCommand: vi.fn(),
        enforceSlice: () => ({ removedRpaths: [] }),
        makeTemporaryDirectory: () => temporaryDirectory,
        readMode: () => 0o100755,
        applyMode: vi.fn(),
        replaceFile,
        removeTemporaryDirectory
      })
    ).toThrow(/architecture set changed during sanitation/)
    expect(replaceFile).not.toHaveBeenCalled()
    expect(removeTemporaryDirectory).toHaveBeenCalledWith(temporaryDirectory)
  })

  it('rejects non-system linked libraries instead of rewriting them', async () => {
    const { enforceDarwinLoadPathContract } = await loadBuildRuntime()
    const runCommand = vi.fn()

    expect(() =>
      enforceDarwinLoadPathContract('/tmp/deepchat-freefall', {
        inspectExecutable: () => ({
          rpaths: ['/usr/lib/swift'],
          linkedLibraries: ['/Users/runner/build/libInjected.dylib']
        }),
        inspectArchitectures: () => ['arm64'],
        runCommand
      })
    ).toThrow(/non-system linked libraries.*libInjected/)
    expect(runCommand).not.toHaveBeenCalled()
  })

  it('preserves sanitation and temporary-slice cleanup failures', async () => {
    const { enforceDarwinLoadPathContract } = await loadBuildRuntime()
    const sanitationError = new Error('slice sanitation failed')
    const cleanupError = new Error('slice cleanup failed')

    let error: unknown
    try {
      enforceDarwinLoadPathContract('/tmp/deepchat-freefall', {
        inspectExecutable: () => ({
          rpaths: ['/Applications/Xcode.app/usr/lib/swift'],
          linkedLibraries: []
        }),
        inspectArchitectures: () => ['x86_64', 'arm64'],
        ensureToolAvailable: vi.fn(),
        runCommand: vi.fn(),
        enforceSlice: () => {
          throw sanitationError
        },
        makeTemporaryDirectory: () => '/tmp/deepchat-freefall-slices',
        readMode: () => 0o755,
        applyMode: vi.fn(),
        replaceFile: vi.fn(),
        removeTemporaryDirectory: () => {
          throw cleanupError
        }
      })
    } catch (caught) {
      error = caught
    }

    expect(error).toBeInstanceOf(AggregateError)
    expect((error as AggregateError).errors).toEqual([sanitationError, cleanupError])
  })

  it('fails if a disallowed RPATH remains after sanitation', async () => {
    const { enforceDarwinLoadPathContract } = await loadBuildRuntime()
    const xcodeRpath = '/Applications/Xcode.app/Contents/Developer/usr/lib/swift/macosx'
    const inspectExecutable = vi.fn(() => ({
      rpaths: [xcodeRpath],
      linkedLibraries: ['/usr/lib/libSystem.B.dylib']
    }))

    expect(() =>
      enforceDarwinLoadPathContract('/tmp/deepchat-freefall', {
        inspectExecutable,
        inspectArchitectures: () => ['arm64'],
        ensureToolAvailable: vi.fn(),
        runCommand: vi.fn()
      })
    ).toThrow(/still contains non-system RPATHs/)
  })
})

import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import fs from 'node:fs'
import { chmod, mkdir, mkdtemp, readFile, readdir, rename, rm, symlink, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { unzipSync } from 'fflate'
import { afterEach, describe, expect, it, vi } from 'vitest'


vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

const ROOT = process.cwd()
const tempRoots: string[] = []

async function createCuaPluginFixture() {
  const root = await mkdtemp(path.join(os.tmpdir(), 'deepchat-package-plugin-'))
  tempRoots.push(root)
  const pluginDir = path.join(root, 'cua')
  const runtimeTargets = ['x64', 'arm64']
  const manifest = {
    id: 'com.deepchat.plugins.cua',
    name: 'Computer Use',
    version: '0.0.0',
    publisher: 'DeepChat',
    engines: {
      deepchat: '>=0.0.0',
      platforms: ['win32', 'linux'],
      targets: ['win32/x64', 'win32/arm64', 'linux/x64']
    },
    activationEvents: ['onEnable'],
    capabilities: ['runtime.manage', 'mcp.register'],
    source: {
      type: 'deepchat-official',
      url: '${github.release.download}/deepchat-plugin-cua-${app.version}-${target.platform}-${arch}.dcplugin',
      publisher: 'DeepChat'
    },
    runtime: {
      id: 'cua-driver',
      type: 'external-helper',
      displayName: 'CUA Driver',
      adapter: 'cua-embedded-v1',
      integrityDescriptor: 'runtime/${target.platform}/${arch}/integrity.json',
      adapterContract: {
        hostBundleId: 'com.wefonk.deepchat',
        driverVersion: '0.19.2',
        contractVersion: '0.6.0',
        toolsListSchemaVersion: '1',
        capabilityVersion: '1',
        mcpProtocolVersion: '2025-06-18'
      },
      detect: [
        'plugin:runtime/win32/${arch}/cua-driver.exe',
        'plugin:runtime/linux/${arch}/cua-driver'
      ]
    },
    mcpServers: [
      {
        id: 'cua-driver',
        displayName: 'CUA Driver',
        transport: 'stdio',
        command: '${runtime.cua-driver.command}',
        args: ['mcp', '--embedded'],
        startMode: 'onDemand',
        surfaces: ['tools'],
        toolCatalog: 'runtime/${target.platform}/${arch}/tool-catalog.json',
        inheritEnv: 'minimal'
      }
    ],
    toolPolicies: [
      {
        serverId: 'cua-driver',
        tools: {
          check_permissions: 'allow'
        }
      }
    ]
  }
  const toolCatalog = `${JSON.stringify(
    {
      version: '0.19.2',
      tools: [
        {
          name: 'check_permissions',
          description: 'Check native permissions.',
          input_schema: {
            type: 'object',
            properties: {},
            required: []
          },
          read_only: false,
          destructive: false,
          idempotent: true
        }
      ]
    },
    null,
    2
  )}\n`

  await mkdir(pluginDir, { recursive: true })
  await writeFile(path.join(pluginDir, 'plugin.json'), `${JSON.stringify(manifest, null, 2)}\n`)
  for (const arch of runtimeTargets) {
    const runtimeDir = path.join(pluginDir, 'runtime', 'win32', arch)
    await mkdir(runtimeDir, { recursive: true })
    await writeFile(path.join(runtimeDir, 'cua-driver.exe'), 'driver')
    await writeFile(path.join(runtimeDir, 'tool-catalog.json'), toolCatalog)
  }
  const linuxRuntimeDir = path.join(pluginDir, 'runtime', 'linux', 'x64')
  const linuxExecutable = path.join(linuxRuntimeDir, 'cua-driver')
  await mkdir(linuxRuntimeDir, { recursive: true })
  await writeFile(linuxExecutable, 'driver')
  await writeFile(path.join(linuxRuntimeDir, 'tool-catalog.json'), toolCatalog)
  await chmod(linuxExecutable, 0o755)

  return { root, pluginDir }
}

function runPackagePlugin(
  pluginDir: string,
  outDir: string,
  platform: string,
  arch: string,
  options: { purpose?: string; env?: NodeJS.ProcessEnv } = {}
) {
  const purposeArgs = options.purpose ? ['--purpose', options.purpose] : []
  return spawnSync(
    process.execPath,
    [
      'scripts/package-plugin.mjs',
      '--out',
      outDir,
      '--target-platform',
      platform,
      '--target-arch',
      arch,
      ...purposeArgs,
      pluginDir
    ],
    {
      cwd: ROOT,
      encoding: 'utf8',
      env: {
        ...process.env,
        PACKAGE_PURPOSE: options.purpose ?? '',
        ...options.env
      }
    }
  )
}

async function loadPackagePlugin() {
  return (await import('../../../scripts/package-plugin.mjs')) as {
    verifyComputerUseRuntimeIntegrity: (
      pluginDir: string,
      args: { targetPlatform: string; targetArch: string }
    ) => unknown
    writeComputerUseRuntimeIntegrityDescriptor: (
      pluginDir: string,
      args: { targetPlatform: string; targetArch: string; purpose?: string }
    ) => {
      descriptor: Record<string, unknown>
      descriptorPath: string
    }
  }
}

describe('package-plugin', () => {
  afterEach(async () => {
    await Promise.all(tempRoots.splice(0).map((root) => rm(root, { recursive: true, force: true })))
  })

  it.runIf(process.platform !== 'win32')(
    'builds a cold Linux dev runtime and reuses it only for the pinned release',
    async () => {
      const { root, pluginDir } = await createCuaPluginFixture()
      const runtimeDir = path.join(pluginDir, 'runtime', 'linux', 'x64')
      const catalog = await readFile(path.join(runtimeDir, 'tool-catalog.json'), 'utf8')
      await rm(runtimeDir, { recursive: true })

      const upstreamFile = 'plugins/cua/vendor/cua-driver/upstream.json'
      const metadata = JSON.parse(await readFile(upstreamFile, 'utf8'))
      const asset = metadata.assets['linux-x64']
      const archivedDriver = path.join(root, 'cua-driver')
      const script = `#!/bin/sh\ncat <<'CATALOG'\n${catalog}CATALOG\n`
      await writeFile(archivedDriver, script, { mode: 0o755 })
      expect(spawnSync('tar', ['-czf', asset.name, 'cua-driver'], { cwd: root }).status).toBe(0)
      const hash = (data: string | Buffer) => createHash('sha256').update(data).digest('hex')
      asset.sha256 = hash(await readFile(path.join(root, asset.name)))
      const checksums = `${asset.sha256}  ${asset.name}\n`
      metadata.checksumsSha256 = hash(checksums)
      await writeFile(path.join(root, metadata.checksumsAsset), checksums)
      const metadataFile = path.join(root, 'upstream.json')
      await writeFile(metadataFile, JSON.stringify(metadata))

      const host = path.join(root, 'host.cjs')
      await writeFile(
        host,
        [
          "Object.defineProperty(process, 'platform', { value: 'linux' })",
          "Object.defineProperty(process, 'arch', { value: 'x64' })",
          "global.fetch = () => { throw new Error('offline fixture') }"
        ].join('\n')
      )
      const args = ['--require', host, 'scripts/build-cua-plugin-runtime.mjs', '--dev']
      const prepare = () =>
        spawnSync(process.execPath, args, {
          encoding: 'utf8',
          env: {
            ...process.env,
            DEEPCHAT_CUA_PLUGIN_DIR: pluginDir,
            DEEPCHAT_CUA_VENDOR_ROOT: root,
            DEEPCHAT_CUA_DOWNLOAD_CACHE: root
          }
        })
      const cold = prepare()
      expect(cold.status, cold.stderr).toBe(0)
      await rm(path.join(root, asset.name))
      const warm = prepare()
      expect(warm.status, warm.stderr).toBe(0)
      asset.sha256 = '0'.repeat(64)
      await writeFile(metadataFile, JSON.stringify(metadata))
      expect(prepare().stderr).toContain('offline fixture')
    }
  )

  it.each(['', 'runtime', 'runtime/linux', 'runtime/linux/x64'])(
    'rejects cached runtimes reached through a linked directory at %j',
    async (relative) => {
      const { root, pluginDir } = await createCuaPluginFixture()
      const { verifyComputerUseRuntimeIntegrity, writeComputerUseRuntimeIntegrityDescriptor } =
        await loadPackagePlugin()
      const target = { targetPlatform: 'linux', targetArch: 'x64' }
      writeComputerUseRuntimeIntegrityDescriptor(pluginDir, target)
      const directory = path.join(pluginDir, relative)
      const moved = path.join(root, 'moved')
      await rename(directory, moved)
      await symlink(moved, directory, 'junction')
      expect(() => verifyComputerUseRuntimeIntegrity(pluginDir, target)).toThrow(/real directory/)
    }
  )

  it('scopes reviewed platform-specific tool policies to each target catalog', async () => {
    const fixture = await createCuaPluginFixture()
    const outDir = path.join(fixture.root, 'out')
    const manifestPath = path.join(fixture.pluginDir, 'plugin.json')
    const manifest = JSON.parse(await readFile(manifestPath, 'utf8'))
    Object.assign(manifest.toolPolicies[0].tools, {
      debug_window_info: 'deny',
      mouse_button_down: 'deny',
      mouse_button_up: 'deny',
      mouse_drag: 'deny',
      parallel_mouse_drag: 'ask'
    })
    await writeFile(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`)

    const createTool = (name: string, destructive: boolean) => ({
      name,
      description: `${name} fixture.`,
      input_schema: { type: 'object', properties: {}, required: [] },
      read_only: !destructive,
      destructive,
      idempotent: true
    })
    const linuxCatalogPath = path.join(
      fixture.pluginDir,
      'runtime',
      'linux',
      'x64',
      'tool-catalog.json'
    )
    const linuxCatalog = JSON.parse(await readFile(linuxCatalogPath, 'utf8'))
    linuxCatalog.tools.push(
      createTool('mouse_button_down', true),
      createTool('mouse_button_up', true),
      createTool('mouse_drag', true),
      createTool('parallel_mouse_drag', true)
    )
    await writeFile(linuxCatalogPath, `${JSON.stringify(linuxCatalog, null, 2)}\n`)

    const windowsCatalogPath = path.join(
      fixture.pluginDir,
      'runtime',
      'win32',
      'x64',
      'tool-catalog.json'
    )
    const windowsCatalog = JSON.parse(await readFile(windowsCatalogPath, 'utf8'))
    windowsCatalog.tools.push(createTool('debug_window_info', false))
    await writeFile(windowsCatalogPath, `${JSON.stringify(windowsCatalog, null, 2)}\n`)

    for (const [platform, expectedPolicy] of [
      [
        'linux',
        {
          check_permissions: 'allow',
          mouse_button_down: 'deny',
          mouse_button_up: 'deny',
          mouse_drag: 'deny',
          parallel_mouse_drag: 'ask'
        }
      ],
      ['win32', { check_permissions: 'allow', debug_window_info: 'deny' }]
    ] as const) {
      const result = runPackagePlugin(fixture.pluginDir, outDir, platform, 'x64')
      if (result.status !== 0) {
        throw new Error(result.stderr || result.stdout)
      }
      const artifactPath = path.join(
        outDir,
        `deepchat-plugin-cua-0.0.0-${platform}-x64.dcplugin`
      )
      const files = unzipSync(new Uint8Array(await readFile(artifactPath)))
      const packagedManifest = JSON.parse(Buffer.from(files['plugin.json']).toString('utf8'))
      const packagedPolicy = packagedManifest.toolPolicies[0].tools
      const packagedPolicyFile = JSON.parse(
        Buffer.from(files['policies/tool-policy.json']).toString('utf8')
      )

      expect(JSON.parse(Buffer.from(files['mcp/cua-driver.json']).toString('utf8'))).toEqual(
        packagedManifest.mcpServers[0]
      )
      expect(packagedPolicy).toEqual(expectedPolicy)
      expect(packagedPolicyFile).toEqual(packagedManifest.toolPolicies[0])
    }
  })

  it.each([
    ['cua', 'darwin'],
    ['freefall', 'win32'],
    ['freefall', 'linux']
  ])('rejects packaging %s for %s', (name, platform) => {
    const result = runPackagePlugin(path.join(ROOT, 'plugins', name), os.tmpdir(), platform, 'x64')
    expect(result.status).not.toBe(0)
    expect(result.stderr).toContain(
      `Plugin com.deepchat.plugins.${name} does not support ${platform}/x64`
    )
  })

  it('restores the previous descriptor when replacement fails', async () => {
    const fixture = await createCuaPluginFixture()
    const { writeComputerUseRuntimeIntegrityDescriptor } = await loadPackagePlugin()
    const runtimeDir = path.join(fixture.pluginDir, 'runtime', 'win32', 'x64')
    const integrityPath = path.join(runtimeDir, 'integrity.json')
    const previousDescriptor = 'previous descriptor'
    await writeFile(integrityPath, previousDescriptor)

    const renameSync = fs.renameSync.bind(fs)
    let replacementAttempts = 0
    const renameSpy = vi.spyOn(fs, 'renameSync').mockImplementation((source, destination) => {
      if (String(source).endsWith('.tmp') && String(destination) === integrityPath) {
        replacementAttempts += 1
        throw Object.assign(
          new Error(replacementAttempts === 1 ? 'target exists' : 'replacement failed'),
          { code: replacementAttempts === 1 ? 'EEXIST' : 'EIO' }
        )
      }
      renameSync(source, destination)
    })

    try {
      expect(() =>
        writeComputerUseRuntimeIntegrityDescriptor(fixture.pluginDir, {
          targetPlatform: 'win32',
          targetArch: 'x64'
        })
      ).toThrow('replacement failed')
    } finally {
      renameSpy.mockRestore()
    }

    expect(replacementAttempts).toBe(2)
    expect(await readFile(integrityPath, 'utf8')).toBe(previousDescriptor)
    expect(
      (await readdir(runtimeDir)).filter((name) => name.startsWith('.integrity.json-'))
    ).toEqual([])
  })

  it('recognizes Linux cua-driver on Windows hosts where POSIX execute bits are unavailable', async () => {
    const fixture = await createCuaPluginFixture()
    const { writeComputerUseRuntimeIntegrityDescriptor } = await loadPackagePlugin()
    const linuxBinary = path.join(fixture.pluginDir, 'runtime', 'linux', 'x64', 'cua-driver')
    await chmod(linuxBinary, 0o644)

    const originalPlatform = Object.getOwnPropertyDescriptor(process, 'platform')
    Object.defineProperty(process, 'platform', { value: 'win32', configurable: true })
    try {
      const { descriptor } = writeComputerUseRuntimeIntegrityDescriptor(fixture.pluginDir, {
        targetPlatform: 'linux',
        targetArch: 'x64'
      })
      expect(descriptor.executablePaths).toEqual(['cua-driver'])
    } finally {
      if (originalPlatform) {
        Object.defineProperty(process, 'platform', originalPlatform)
      }
    }
  })

})

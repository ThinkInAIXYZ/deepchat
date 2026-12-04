import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import { chmod, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises'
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
const DARWIN_HELPER_APP = 'DeepChat Computer Use.app'
const DARWIN_HELPER_EXECUTABLE = 'deepchat-cua-driver'
const DARWIN_HELPER_BUNDLE_ID = 'com.deepchat.computeruse.helper'

function darwinInfoPlist({
  bundleId = DARWIN_HELPER_BUNDLE_ID,
  executable = DARWIN_HELPER_EXECUTABLE
} = {}) {
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
  <dict>
    <key>CFBundleIdentifier</key>
    <string>${bundleId}</string>
    <key>CFBundleName</key>
    <string>DeepChat Computer Use</string>
    <key>CFBundleDisplayName</key>
    <string>DeepChat Computer Use</string>
    <key>CFBundleExecutable</key>
    <string>${executable}</string>
  </dict>
</plist>
`
}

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
      platforms: ['darwin', 'win32', 'linux'],
      targets: ['darwin/arm64', 'darwin/x64', 'win32/x64', 'win32/arm64', 'linux/x64']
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
        'app-helper:DeepChat Computer Use.app/Contents/MacOS/deepchat-cua-driver',
        'plugin:runtime/darwin/${arch}/DeepChat Computer Use.app/Contents/MacOS/deepchat-cua-driver',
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
    const darwinAppDir = path.join(pluginDir, 'runtime', 'darwin', arch, DARWIN_HELPER_APP)
    const darwinExecutable = path.join(
      darwinAppDir,
      'Contents',
      'MacOS',
      DARWIN_HELPER_EXECUTABLE
    )
    await mkdir(path.dirname(darwinExecutable), { recursive: true })
    await mkdir(path.join(darwinAppDir, 'Contents'), { recursive: true })
    await writeFile(path.join(darwinAppDir, 'Contents', 'Info.plist'), darwinInfoPlist())
    await writeFile(darwinExecutable, 'driver')
    await writeFile(path.join(pluginDir, 'runtime', 'darwin', arch, 'tool-catalog.json'), toolCatalog)
    await chmod(darwinExecutable, 0o755)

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
    writeCuaRuntimeIntegrityDescriptor: (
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
      ['darwin', { check_permissions: 'allow' }],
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

      expect(packagedPolicy).toEqual(expectedPolicy)
      expect(packagedPolicyFile).toEqual(packagedManifest.toolPolicies[0])
    }
  })

  it('restores the previous descriptor when replacement fails', async () => {
    const fixture = await createCuaPluginFixture()
    const { writeCuaRuntimeIntegrityDescriptor } = await loadPackagePlugin()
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
        writeCuaRuntimeIntegrityDescriptor(fixture.pluginDir, {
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

})

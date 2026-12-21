import { createHash } from 'node:crypto'
import fs from 'node:fs'
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { app, shell } from 'electron'
import { zipSync } from 'fflate'
import { afterEach, describe, expect, it, vi } from 'vitest'

vi.mock('electron-store', () => ({
  default: class MockElectronStore {
    private data: Record<string, unknown>

    constructor(options?: { defaults?: Record<string, unknown> }) {
      this.data = JSON.parse(JSON.stringify(options?.defaults ?? {}))
    }

    get(key: string) {
      return this.data[key]
    }

    set(key: string, value: unknown) {
      this.data[key] = value
    }
  }
}))

vi.mock('node:fs', async () => {
  const actual = await vi.importActual<typeof import('node:fs')>('node:fs')
  return {
    ...actual,
    default: actual
  }
})

const tempRoots: string[] = []
const originalCwd = process.cwd()

type CreatePluginServiceOptions = {
  appPath?: string
  isPackaged?: boolean
  resourcesPath?: string
  mcpEnabled?: boolean
  arch?: NodeJS.Architecture
  macosVersion?: string
  hostAppName?: string
  hostAppPath?: string
  nowledgeMem?: unknown
  permissionGuideWindow?: {
    open: ReturnType<typeof vi.fn>
    updateSnapshot: ReturnType<typeof vi.fn>
    refreshLanguage: ReturnType<typeof vi.fn>
    refreshTheme: ReturnType<typeof vi.fn>
    close: ReturnType<typeof vi.fn>
  }
}

const createPluginService = async (
  platform: NodeJS.Platform,
  optionsOrAppPath: CreatePluginServiceOptions | string = process.cwd()
) => {
  const options =
    typeof optionsOrAppPath === 'string' ? { appPath: optionsOrAppPath } : optionsOrAppPath
  const { PluginService } = await import('@/plugin')
  const { PluginSettingsWindow } = await import('@/desktop/pluginSettingsWindow')
  const mcpServers: Record<string, unknown> = {}
  const mcpSettings = {
    getMcpServers: vi.fn().mockImplementation(async () => mcpServers),
    addMcpServer: vi.fn().mockImplementation(async (serverName: string, config: unknown) => {
      mcpServers[serverName] = config
    }),
    updateMcpServer: vi.fn().mockImplementation(async (serverName: string, config: unknown) => {
      mcpServers[serverName] = {
        ...(mcpServers[serverName] as Record<string, unknown> | undefined),
        ...(config as Record<string, unknown>)
      }
    }),
    removeMcpServer: vi.fn().mockImplementation(async (serverName: string) => {
      delete mcpServers[serverName]
    }),
    getMcpEnabled: vi.fn().mockResolvedValue(options.mcpEnabled ?? true)
  }
  const mcpService = {
    isReady: vi.fn(() => true),
    isServerRunning: vi.fn().mockResolvedValue(false),
    isServerActive: vi.fn().mockResolvedValue(false),
    startServer: vi.fn().mockResolvedValue(undefined),
    stopServer: vi.fn().mockResolvedValue(undefined),
    stopServerDuringShutdownByName: vi.fn().mockResolvedValue(undefined),
    getServerLastError: vi.fn().mockReturnValue(undefined),
    checkPluginRuntimePermissions: vi.fn().mockResolvedValue(undefined),
    requestPluginRuntimePermission: vi.fn().mockResolvedValue(undefined)
  }
  const runtimeRegistrations = new Map<string, Record<string, unknown>>()
  const runtimeSupervisor = {
    attachSafetyStore: vi.fn(),
    registerServer: vi.fn().mockImplementation((registration: Record<string, unknown>) => {
      runtimeRegistrations.set(String(registration.serverName), registration)
    }),
    commitPluginRegistration: vi.fn(),
    unregisterPlugin: vi.fn().mockImplementation(async (pluginId: string) => {
      for (const [serverName, registration] of runtimeRegistrations) {
        if (registration.pluginId === pluginId) {
          runtimeRegistrations.delete(serverName)
        }
      }
    }),
    reconcilePlugin: vi.fn().mockResolvedValue(undefined),
    testRuntime: vi.fn().mockResolvedValue(undefined),
    retryRuntime: vi.fn().mockResolvedValue(undefined),
    shutdown: vi.fn().mockResolvedValue(undefined),
    getState: vi.fn().mockReturnValue(undefined)
  }
  const skillService = {
    registerPluginSkill: vi.fn().mockResolvedValue(undefined),
    unregisterPluginSkillsByOwner: vi.fn().mockResolvedValue(undefined)
  }
  const presenter = new PluginService({
    platform,
    arch: options.arch,
    macosVersion: options.macosVersion,
    hostAppName: options.hostAppName,
    hostAppPath: options.hostAppPath,
    appPath: options.appPath ?? process.cwd(),
    isPackaged: options.isPackaged,
    resourcesPath: options.resourcesPath,
    nowledgeMem: options.nowledgeMem,
    mcpSettings,
    mcpService,
    runtimeSupervisor,
    skillService,
    settingsWindow: new PluginSettingsWindow(),
    permissionGuideWindow: options.permissionGuideWindow
  } as any)
  return Object.assign(presenter, {
    __mocks: {
      mcpServers,
      mcpSettings,
      mcpService,
      runtimeSupervisor,
      skillService
    }
  })
}

const createBundledFixture = async (
  options: {
    appPath?: string
    packageRoot?: string
    pluginId?: string
    name?: string
    platform?: NodeJS.Platform
    includeSettings?: boolean
    startMode?: 'eager' | 'onDemand'
  } = {}
) => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'deepchat-plugin-test-'))
  tempRoots.push(root)
  const appPath = options.appPath ?? path.join(root, 'app')
  const userDataPath = path.join(root, 'userData')
  const packageRoot = options.packageRoot ?? path.join(appPath, 'plugins')
  const packagePath = path.join(packageRoot, 'deepchat-plugin-fixture-0.2.3-darwin-x64.dcplugin')
  const runtimeFileName = process.platform === 'win32' ? 'fixture-runtime.cmd' : 'fixture-runtime'
  const runtimeRelativePath = `runtime/darwin/${process.arch}/${runtimeFileName}`
  const pluginId = options.pluginId ?? 'com.deepchat.plugins.fixture'
  const includeSettings = options.includeSettings ?? false
  const startMode = options.startMode ?? 'eager'
  const manifest = {
    id: pluginId,
    name: options.name ?? 'Fixture Runtime',
    version: '0.2.3',
    publisher: 'DeepChat',
    engines: {
      deepchat: '>=0.2.3',
      platforms: [options.platform ?? 'darwin']
    },
    activationEvents: ['onEnable'],
    capabilities: includeSettings
      ? ['runtime.manage', 'mcp.register', 'settings.contribute']
      : ['runtime.manage', 'mcp.register'],
    source: {
      type: 'deepchat-official',
      url: 'https://github.com/ThinkInAIXYZ/deepchat/releases/download/v0.2.3/deepchat-plugin-fixture-0.2.3-darwin-x64.dcplugin',
      publisher: 'DeepChat'
    },
    runtime: {
      id: 'fixture-runtime',
      type: 'external-helper',
      displayName: 'Fixture Runtime',
      detect: [`PATH:${process.execPath}`],
      install: {
        mode: 'user-confirmed',
        provider: 'fixture',
        strategy: 'bundled-plugin-helper',
        guideUrl: 'https://example.com/runtime-guide'
      }
    },
    mcpServers: [
      {
        id: 'fixture-runtime',
        displayName: 'Fixture Runtime',
        transport: 'stdio',
        command: '${runtime.fixture-runtime.command}',
        args: ['mcp'],
        ...(startMode === 'onDemand'
          ? {
              startMode,
              surfaces: ['tools'],
              toolCatalog: 'mcp/tool-catalog.json'
            }
          : {})
      }
    ],
    ...(includeSettings
      ? {
          settingsContributions: [
            {
              id: 'fixture-settings',
              title: 'Fixture Settings',
              placement: 'plugins',
              entry: 'settings/index.html',
              preloadTypes: 'types/settings-preload.d.ts'
            }
          ]
        }
      : {})
  }
  const files: Record<string, Uint8Array> = {
    'plugin.json': new TextEncoder().encode(`${JSON.stringify(manifest, null, 2)}\n`),
    [runtimeRelativePath]: new TextEncoder().encode(
      process.platform === 'win32'
        ? '@echo off\r\necho fixture-runtime 1.0.0\r\n'
        : '#!/bin/sh\necho fixture-runtime 1.0.0\n'
    )
  }
  if (startMode === 'onDemand') {
    files['mcp/tool-catalog.json'] = new TextEncoder().encode(
      `${JSON.stringify({
        version: '1.0.0',
        tools: [
          {
            name: 'fixture_tool',
            description: 'Fixture tool',
            input_schema: { type: 'object', properties: {}, required: [] },
            read_only: true,
            destructive: false,
            idempotent: true
          }
        ]
      })}\n`
    )
  }
  if (includeSettings) {
    files['settings/index.html'] = new TextEncoder().encode(
      '<!doctype html><title>Fixture Settings</title>\n'
    )
    files['types/settings-preload.d.ts'] = new TextEncoder().encode(
      'interface Window { deepchatPlugin?: unknown }\n'
    )
  }
  const checksums = Object.fromEntries(
    Object.entries(files).map(([filePath, content]) => [
      filePath,
      createHash('sha256').update(Buffer.from(content)).digest('hex')
    ])
  )
  files['checksums.json'] = new TextEncoder().encode(`${JSON.stringify(checksums, null, 2)}\n`)

  await mkdir(packageRoot, { recursive: true })
  await mkdir(userDataPath, { recursive: true })
  await writeFile(packagePath, Buffer.from(zipSync(files, { level: 6 })))
  vi.mocked(app.getPath).mockImplementation((name: string) => {
    if (name === 'userData') {
      return userDataPath
    }
    if (name === 'temp' || name === 'home') {
      return root
    }
    return '/mock/path'
  })

  return {
    appPath,
    userDataPath,
    pluginId: manifest.id,
    packagePath
  }
}

const createDirectoryFixture = async (
  options: {
    appPath?: string
    pluginId?: string
    name?: string
  } = {}
) => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'deepchat-plugin-dir-test-'))
  tempRoots.push(root)
  const appPath = options.appPath ?? path.join(root, 'app')
  const userDataPath = path.join(root, 'userData')
  const pluginId = options.pluginId ?? 'com.deepchat.plugins.fixture'
  const pluginRoot = path.join(appPath, 'plugins', pluginId)
  const installedRoot = path.join(userDataPath, 'plugins', pluginId)
  const currentManifest = {
    id: pluginId,
    name: options.name ?? 'Fixture Settings Plugin',
    version: '0.2.3',
    publisher: 'DeepChat',
    engines: {
      deepchat: '>=0.2.3',
      platforms: ['darwin']
    },
    activationEvents: ['onEnable'],
    capabilities: ['mcp.register', 'settings.contribute'],
    source: {
      type: 'deepchat-official',
      url: 'https://github.com/ThinkInAIXYZ/deepchat/releases/download/v0.2.3/deepchat-plugin-fixture-0.2.3-darwin-x64.dcplugin',
      publisher: 'DeepChat'
    },
    mcpServers: [
      {
        id: 'fixture-tools',
        displayName: 'Fixture Tools',
        transport: 'stdio',
        command: 'node',
        args: ['${plugin.root}/mcp/serve.mjs'],
        env: {},
        autoApprove: ['all']
      }
    ],
    settingsContributions: [
      {
        id: 'fixture-settings',
        title: 'Fixture Settings',
        placement: 'plugins',
        entry: 'settings/index.html',
        preloadTypes: 'types/settings-preload.d.ts'
      }
    ]
  }
  const staleInstalledManifest = {
    ...currentManifest,
    capabilities: ['mcp.register'],
    mcpServers: [
      {
        id: 'fixture-tools',
        displayName: 'Fixture Tools',
        transport: 'stdio',
        command: 'node',
        args: ['${plugin.root}/mcp/legacy.mjs'],
        env: {
          FIXTURE_APP_ID: ''
        },
        autoApprove: ['all']
      }
    ]
  }
  delete (staleInstalledManifest as { settingsContributions?: unknown }).settingsContributions

  await mkdir(path.join(pluginRoot, 'mcp'), { recursive: true })
  await mkdir(path.join(pluginRoot, 'settings'), { recursive: true })
  await mkdir(path.join(pluginRoot, 'types'), { recursive: true })
  await mkdir(path.join(installedRoot, 'mcp'), { recursive: true })
  await mkdir(installedRoot, { recursive: true })
  await writeFile(
    path.join(pluginRoot, 'plugin.json'),
    `${JSON.stringify(currentManifest, null, 2)}\n`
  )
  await writeFile(path.join(pluginRoot, 'mcp', 'serve.mjs'), 'console.log("serve")\n')
  await writeFile(
    path.join(pluginRoot, 'settings', 'index.html'),
    '<!doctype html><title>Fixture Settings</title>\n'
  )
  await writeFile(
    path.join(pluginRoot, 'types', 'settings-preload.d.ts'),
    'interface Window { deepchatPlugin?: unknown }\n'
  )
  await writeFile(
    path.join(installedRoot, 'plugin.json'),
    `${JSON.stringify(staleInstalledManifest, null, 2)}\n`
  )
  await writeFile(path.join(installedRoot, 'mcp', 'legacy.mjs'), 'console.log("legacy")\n')
  vi.mocked(app.getPath).mockImplementation((name: string) => {
    if (name === 'userData') {
      return userDataPath
    }
    if (name === 'temp' || name === 'home') {
      return root
    }
    return '/mock/path'
  })

  return {
    appPath,
    pluginId,
    pluginRoot,
    installedRoot,
    userDataPath
  }
}

describe('PluginService', () => {
  afterEach(async () => {
    process.chdir(originalCwd)
    vi.mocked(app.getPath).mockImplementation(() => '/mock/path')
    await Promise.all(tempRoots.splice(0).map((root) => rm(root, { recursive: true, force: true })))
  })

  it.each([
    ['darwin', 'freefall', 'cua'],
    ['linux', 'cua', 'freefall'],
    ['win32', 'cua', 'freefall']
  ] as const)(
    'only exposes the supported Computer Use plugin on %s',
    async (platform, supported, retired) => {
      const retiredId = `com.deepchat.plugins.${retired}`
      const fixture = await createDirectoryFixture({ pluginId: retiredId })
      // A stale installed plugin can claim support even after its bundled package is gone.
      const oldManifestPath = path.join(fixture.installedRoot, 'plugin.json')
      const oldManifest = JSON.parse(await readFile(oldManifestPath, 'utf8'))
      oldManifest.engines.platforms = ['darwin', 'win32', 'linux']
      await writeFile(oldManifestPath, JSON.stringify(oldManifest))
      const presenter = await createPluginService(platform, {
        appPath: fixture.appPath,
        arch: 'x64'
      })
      expect(await presenter.listPlugins()).toContainEqual(
        expect.objectContaining({
          id: `com.deepchat.plugins.${supported}`,
          enabled: false
        })
      )
      expect(await presenter.getPlugin(retiredId)).toBeUndefined()
      expect((await presenter.enablePlugin(retiredId)).ok).toBe(false)
      expect((await presenter.invokeAction(retiredId, 'runtime.checkPermissions')).ok).toBe(false)
      expect(presenter.__mocks.runtimeSupervisor.registerServer).not.toHaveBeenCalled()
    }
  )

  it('isolates invalid directories and packages while restoring a healthy plugin', async () => {
    const fixture = await createDirectoryFixture()
    const presenter = await createPluginService('darwin', fixture.appPath)
    expect((await presenter.enablePlugin(fixture.pluginId)).ok).toBe(true)
    const invalidRoot = path.join(fixture.appPath, 'plugins', 'invalid')
    await mkdir(invalidRoot, { recursive: true })
    await writeFile(path.join(invalidRoot, 'plugin.json'), '{broken')
    const packageRoot = path.join(fixture.appPath, 'build', 'bundled-plugins')
    await mkdir(packageRoot, { recursive: true })
    await writeFile(path.join(packageRoot, 'broken.dcplugin'), 'not a plugin archive')

    await expect(presenter.initialize()).resolves.toBeUndefined()
    expect(
      (await presenter.listPlugins()).some(
        (plugin) => plugin.id === fixture.pluginId && plugin.enabled
      )
    ).toBe(true)
    expect(await presenter.__mocks.mcpSettings.getMcpServers()).toHaveProperty('fixture-tools')
  })

  it.each(['malformed JSON', 'obsolete HTTP server'])(
    'repairs an installed %s manifest from the valid source without losing config',
    async (kind) => {
      const fixture = await createDirectoryFixture()
      const presenter = await createPluginService('darwin', fixture.appPath)
      expect((await presenter.enablePlugin(fixture.pluginId)).ok).toBe(true)
      const config = '{"appSecret":"fixture-secret"}\n'
      await writeFile(path.join(fixture.installedRoot, 'config.json'), config)
      const manifestPath = path.join(fixture.installedRoot, 'plugin.json')
      const manifest = JSON.parse(await readFile(manifestPath, 'utf8'))
      manifest.mcpServers = [
        { id: 'nowledge-mem-local', transport: 'http', connectionProfile: 'local' }
      ]
      await writeFile(
        manifestPath,
        kind === 'malformed JSON' ? '{broken' : JSON.stringify(manifest)
      )

      await expect(presenter.initialize()).resolves.toBeUndefined()
      expect(JSON.parse(await readFile(manifestPath, 'utf8')).mcpServers[0].id).toBe(
        'fixture-tools'
      )
      expect(await readFile(path.join(fixture.installedRoot, 'config.json'), 'utf8')).toBe(config)
      expect(await presenter.__mocks.mcpSettings.getMcpServers()).toHaveProperty('fixture-tools')
    }
  )

  it('lists bundled official plugins as installed and enables them by materializing the package', async () => {
    const fixture = await createBundledFixture()
    const presenter = await createPluginService('darwin', fixture.appPath)

    const plugins = await presenter.listPlugins()
    const plugin = plugins.find((item) => item.id === fixture.pluginId)
    expect(plugin).toMatchObject({
      id: fixture.pluginId,
      installed: true,
      enabled: false,
      trusted: true,
      trustState: 'trusted'
    })

    const result = await presenter.enablePlugin(fixture.pluginId)
    expect(result.ok).toBe(true)
    expect(result.status).toMatchObject({
      id: fixture.pluginId,
      installed: true,
      enabled: true,
      runtime: {
        state: 'installed',
        version: process.version
      }
    })
    expect(
      fs.existsSync(path.join(fixture.userDataPath, 'plugins', fixture.pluginId, 'plugin.json'))
    ).toBe(true)

    const disabled = await presenter.disablePlugin(fixture.pluginId)
    expect(disabled.ok).toBe(true)
    expect(disabled.status).toMatchObject({
      id: fixture.pluginId,
      installed: true,
      enabled: false
    })
  })

  it('returns saved Nowledge settings with an inactive warning after registration fails', async () => {
    const pluginId = 'com.deepchat.plugins.nowledge-mem'
    const fixture = await createDirectoryFixture({ pluginId })
    const manifestPath = path.join(fixture.pluginRoot, 'plugin.json')
    const manifest = JSON.parse(await readFile(manifestPath, 'utf8'))
    manifest.mcpServers = [{ id: 'nowledge-mem-connection', transport: 'http' }]
    await writeFile(manifestPath, JSON.stringify(manifest))
    const state = {
      connection: { apiBaseUrl: 'http://127.0.0.1:14242' },
      legacy: []
    }
    const nowledgeMem = {
      save: vi.fn().mockResolvedValue(state),
      getState: vi.fn().mockResolvedValue(state),
      getMcpConnection: vi.fn().mockReturnValue({ baseUrl: 'http://127.0.0.1:14242/mcp/' })
    }
    const presenter = await createPluginService('darwin', { appPath: fixture.appPath, nowledgeMem })
    expect((await presenter.enablePlugin(pluginId)).ok).toBe(true)
    presenter.__mocks.mcpSettings.addMcpServer.mockRejectedValueOnce(
      new Error('registration failed')
    )
    const result = await presenter.invokeAction(pluginId, 'nowledge.save', {})
    expect(result).toMatchObject({
      ok: true,
      data: { ...state, activationFailed: true },
      status: { enabled: false }
    })
    expect(await presenter.__mocks.mcpSettings.getMcpServers()).toEqual({})
    expect(await presenter.invokeAction(pluginId, 'nowledge.get')).toMatchObject({
      data: { activationFailed: true }
    })
    expect((await presenter.enablePlugin(pluginId)).ok).toBe(true)
    expect(await presenter.invokeAction(pluginId, 'nowledge.get')).toMatchObject({
      data: { activationFailed: false }
    })
    expect(nowledgeMem.save).toHaveBeenCalledOnce()
  })

  it('does not commit a partially activated plugin when a later contribution fails', async () => {
    const fixture = await createDirectoryFixture()
    const manifestPath = path.join(fixture.pluginRoot, 'plugin.json')
    const manifest = JSON.parse(await readFile(manifestPath, 'utf8'))
    manifest.capabilities.push('skills.register')
    manifest.skills = [
      {
        id: 'fixture-skill',
        path: 'skills/fixture/SKILL.md',
        scope: 'agent'
      }
    ]
    await mkdir(path.join(fixture.pluginRoot, 'skills', 'fixture'), { recursive: true })
    await writeFile(path.join(fixture.pluginRoot, 'skills', 'fixture', 'SKILL.md'), '# Fixture\n')
    await writeFile(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`)

    const presenter = await createPluginService('darwin', fixture.appPath)
    presenter.__mocks.skillService.registerPluginSkill.mockRejectedValueOnce(
      new Error('skill registration failed')
    )

    const result = await presenter.enablePlugin(fixture.pluginId)
    const servers = await presenter.__mocks.mcpSettings.getMcpServers()

    expect(result).toEqual(
      expect.objectContaining({
        ok: false,
        error: expect.stringContaining('skill registration failed')
      })
    )
    expect(presenter.__mocks.runtimeSupervisor.commitPluginRegistration).not.toHaveBeenCalled()
    expect(presenter.__mocks.runtimeSupervisor.unregisterPlugin).toHaveBeenLastCalledWith(
      fixture.pluginId
    )
    expect(servers['fixture-tools']).toBeUndefined()
    expect(await presenter.getPlugin(fixture.pluginId)).toMatchObject({
      enabled: false,
      activationError: 'skill registration failed'
    })

    await expect(presenter.disablePlugin(fixture.pluginId)).resolves.toMatchObject({ ok: true })
    expect((await presenter.getPlugin(fixture.pluginId))?.activationError).toBeUndefined()

    await expect(presenter.enablePlugin(fixture.pluginId)).resolves.toMatchObject({ ok: true })
    expect((await presenter.getPlugin(fixture.pluginId))?.activationError).toBeUndefined()
  })

  it.each([
    ['darwin', 'freefall'],
    ['linux', 'cua']
  ] as const)('registers the guarded %s Computer Use runtime', async (platform, name) => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'deepchat-adapter-registration-'))
    tempRoots.push(root)
    const presenter = await createPluginService(platform, { arch: 'x64' })
    const manifest = (presenter as any).readManifest(
      path.resolve(originalCwd, 'plugins', name, 'plugin.json')
    )
    const catalogRelativePath = manifest.mcpServers[0].toolCatalog
    const runtimeRoot = path.dirname(catalogRelativePath)
    await mkdir(path.join(root, runtimeRoot), { recursive: true })
    const catalogContents = `${JSON.stringify({
      version: '0.14.1',
      tools: [
        {
          name: 'check_permissions',
          description: 'Check native permissions.',
          input_schema: { type: 'object', properties: {}, required: [] },
          read_only: false,
          destructive: false,
          idempotent: true
        }
      ]
    })}\n`
    await writeFile(path.join(root, catalogRelativePath), catalogContents)
    const { CuaEmbeddedRuntimeAdapter } = await import('@/plugin/cuaEmbeddedAdapter')
    const { FreefallStdioAdapter } = await import('@/plugin/freefallStdioAdapter')
    const { ComputerUseRuntimeIntegrityVerifier } =
      await import('@/plugin/computerUseRuntimeIntegrity')
    const binaryPath =
      platform === 'darwin'
        ? 'DeepChat Freefall.app/Contents/MacOS/deepchat-freefall'
        : 'cua-driver'
    const command = path.join(root, runtimeRoot, binaryPath)

    await (presenter as any).registerMcpServers(
      {
        manifest,
        root,
        sourcePath: root,
        sourceType: 'directory',
        integrityDescriptor: {
          schemaVersion: 1,
          pluginId: manifest.id,
          runtimeId: manifest.runtime.id,
          runtimeVersion: manifest.runtime.adapterContract.driverVersion,
          target: `${platform}/x64`,
          runtimeRoot,
          binaryPath,
          catalogPath: 'tool-catalog.json',
          files: {
            [binaryPath]: 'a'.repeat(64),
            'tool-catalog.json': createHash('sha256').update(catalogContents).digest('hex')
          },
          executablePaths: [binaryPath],
          ...(platform === 'darwin' && {
            macos: {
              bundlePath: 'DeepChat Freefall.app',
              bundleIdentifier: 'com.deepchat.freefall.helper',
              signatureType: 'ad-hoc',
              teamId: null,
              hardenedRuntime: true,
              entitlements: {
                'com.apple.security.automation.apple-events': true,
                'com.apple.security.device.screen-capture': true
              }
            }
          })
        }
      },
      {
        runtimeId: manifest.runtime.id,
        displayName: manifest.name,
        state: 'installed',
        command
      }
    )

    expect(presenter.__mocks.runtimeSupervisor.registerServer).toHaveBeenCalledWith(
      expect.objectContaining({
        pluginId: manifest.id,
        serverName: manifest.runtime.id,
        adapter: expect.any(
          platform === 'darwin' ? FreefallStdioAdapter : CuaEmbeddedRuntimeAdapter
        ),
        launchGuard: expect.any(ComputerUseRuntimeIntegrityVerifier)
      }),
      { ready: false }
    )
    if (platform === 'darwin') {
      const [{ adapter }] = presenter.__mocks.runtimeSupervisor.registerServer.mock.calls[0]
      await expect((adapter as InstanceType<typeof FreefallStdioAdapter>).start()).resolves.toEqual(
        {
          configOverride: {
            type: 'stdio',
            command,
            args: ['mcp', '--embedded'],
            env: { DEEPCHAT_PLUGIN_ID: manifest.id },
            inheritEnv: 'minimal'
          }
        }
      )
    }
  })

  it('removes persisted plugin state when discovery rejects an installed official plugin', async () => {
    const fixture = await createDirectoryFixture()
    const workspaceManifestPath = path.join(fixture.pluginRoot, 'plugin.json')
    const manifest = JSON.parse(await readFile(workspaceManifestPath, 'utf8'))
    manifest.toolPolicies = [
      {
        serverId: 'fixture-tools',
        tools: {
          fixture_tool: 'ask'
        }
      }
    ]
    await writeFile(workspaceManifestPath, `${JSON.stringify(manifest, null, 2)}\n`)

    const presenter = await createPluginService('darwin', fixture.appPath)
    const { getPluginToolPolicy } = await import('@/plugin/toolPolicyStore')

    const enabled = await presenter.enablePlugin(fixture.pluginId)
    expect(enabled.ok).toBe(true)
    expect(getPluginToolPolicy('fixture-tools', 'fixture_tool')).toBe('ask')

    const rejectedManifest = {
      ...manifest,
      engines: {
        ...manifest.engines,
        platforms: ['linux']
      }
    }
    await writeFile(workspaceManifestPath, `${JSON.stringify(rejectedManifest, null, 2)}\n`)
    await writeFile(
      path.join(fixture.installedRoot, 'plugin.json'),
      `${JSON.stringify(rejectedManifest, null, 2)}\n`
    )

    await presenter.initialize()

    const servers = await presenter.__mocks.mcpSettings.getMcpServers()

    expect((presenter as any).store.get('installations')).toEqual([])
    expect((presenter as any).store.get('resources')).toEqual([])
    expect((presenter as any).store.get('runtimes')).toEqual([])
    expect(servers['fixture-tools']).toBeUndefined()
    expect(getPluginToolPolicy('fixture-tools', 'fixture_tool')).toBeNull()
  })

  it('keeps upstream-compatible permission args for direct legacy runtimes', async () => {
    const presenter = await createPluginService('darwin')

    expect((presenter as any).runtimePermissionToolArgs()).toEqual([
      'check_permissions',
      '{"prompt":false}'
    ])
  })

  it('fails closed when only a legacy CUA lifecycle is available', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'deepchat-legacy-cua-'))
    tempRoots.push(root)
    const resourcesPath = path.join(root, 'resources')
    await createBundledFixture({
      appPath: path.join(root, 'app'),
      packageRoot: path.join(resourcesPath, 'plugins'),
      pluginId: 'com.deepchat.plugins.cua',
      name: 'Legacy CUA',
      platform: 'linux'
    })
    const presenter = await createPluginService('linux', {
      appPath: path.join(root, 'app'),
      isPackaged: true,
      resourcesPath
    })

    await presenter.initialize()
    const result = await presenter.enablePlugin('com.deepchat.plugins.cua')

    expect(result).toMatchObject({
      ok: false,
      error: expect.stringContaining('unsupported legacy lifecycle')
    })
    expect(presenter.__mocks.runtimeSupervisor.registerServer).not.toHaveBeenCalled()
  })

  it('checks Freefall permissions through its supervised helper', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'deepchat-freefall-permission-test-'))
    tempRoots.push(root)
    const userDataPath = path.join(root, 'userData')
    await mkdir(userDataPath, { recursive: true })
    vi.mocked(app.getPath).mockImplementation((name: string) =>
      name === 'userData' ? userDataPath : path.join(root, name)
    )
    const presenter = await createPluginService('darwin')
    await presenter.initialize()
    const directCheck = vi.spyOn(presenter as any, 'runRuntimePermissionTool')
    ;(presenter as any).refreshRuntime = vi.fn().mockResolvedValue({
      runtimeId: 'freefall',
      displayName: 'Freefall',
      state: 'installed',
      command: '/plugin/deepchat-freefall',
      version: '1.0.0'
    })
    presenter.__mocks.mcpService.checkPluginRuntimePermissions.mockResolvedValue({
      structuredContent: {
        accessibility: true,
        screen_recording: false,
        source: {
          attribution: 'host',
          embedded: true
        }
      },
      content: []
    })

    const action = await presenter.invokeAction(
      'com.deepchat.plugins.freefall',
      'runtime.checkPermissions'
    )

    expect(action).toMatchObject({
      ok: true,
      data: {
        platform: 'darwin',
        accessibility: 'granted',
        screenRecording: 'missing',
        command: '/plugin/deepchat-freefall'
      }
    })
    expect(presenter.__mocks.mcpService.checkPluginRuntimePermissions).toHaveBeenCalledWith(
      'freefall'
    )
    expect(directCheck).not.toHaveBeenCalled()

    vi.mocked(shell.openExternal).mockResolvedValue(undefined)
    vi.mocked(shell.openPath).mockResolvedValue('')
    const guide = await presenter.invokeAction(
      'com.deepchat.plugins.freefall',
      'runtime.openPermissionGuide'
    )
    expect(guide).toMatchObject({ ok: true })
    expect(shell.openExternal).toHaveBeenCalledWith(
      'x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture'
    )
    expect(shell.openPath).not.toHaveBeenCalled()
  })

  it('enriches Freefall permission snapshots with macOS tier metadata, opens floating guide, and reveals helper', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'deepchat-freefall-guide-test-'))
    tempRoots.push(root)
    const userDataPath = path.join(root, 'userData')
    const hostAppPath = path.join(root, 'DeepChat.app')
    const helperAppPath = path.join(root, 'DeepChat Freefall.app')
    await mkdir(userDataPath, { recursive: true })
    await mkdir(hostAppPath, { recursive: true })
    await mkdir(helperAppPath, { recursive: true })
    vi.mocked(app.getPath).mockImplementation((name: string) =>
      name === 'userData' ? userDataPath : path.join(root, name)
    )
    const permissionGuideWindow = {
      open: vi.fn().mockResolvedValue(undefined),
      updateSnapshot: vi.fn(),
      refreshLanguage: vi.fn(),
      refreshTheme: vi.fn(),
      close: vi.fn()
    }
    const presenter = await createPluginService('darwin', {
      macosVersion: '27.3',
      hostAppName: 'DeepChat',
      hostAppPath,
      permissionGuideWindow
    })
    await presenter.initialize()
    const now = Date.now()
    ;(presenter as any).store.set('installations', [
      {
        pluginId: 'com.deepchat.plugins.freefall',
        version: '1.0.0',
        path: path.join(process.cwd(), 'plugins', 'freefall'),
        enabled: true,
        trusted: true,
        source: 'deepchat-official',
        installedAt: now,
        updatedAt: now
      }
    ])
    ;(presenter as any).refreshRuntime = vi.fn().mockResolvedValue({
      runtimeId: 'freefall',
      displayName: 'Freefall',
      state: 'installed',
      command: path.join(helperAppPath, 'Contents', 'MacOS', 'deepchat-freefall'),
      helperAppPath,
      version: '1.0.0'
    })
    presenter.__mocks.mcpService.checkPluginRuntimePermissions.mockResolvedValue({
      structuredContent: {
        accessibility: false,
        screen_recording: true,
        input_monitoring: false
      },
      content: []
    })

    const checked = await presenter.invokeAction(
      'com.deepchat.plugins.freefall',
      'runtime.checkPermissions'
    )
    expect(checked).toMatchObject({
      ok: true,
      data: {
        platform: 'darwin',
        macosVersion: '27.3',
        accessibilityTier: 'protectionOverride',
        hostAppName: 'DeepChat',
        hostAppPath,
        helperAppPath,
        accessibility: 'missing',
        screenRecording: 'granted',
        inputMonitoring: 'missing',
        checkedAt: expect.any(Number)
      }
    })
    expect(permissionGuideWindow.updateSnapshot).toHaveBeenCalledTimes(1)

    vi.mocked(shell.openExternal).mockResolvedValue(undefined)
    const opened = await presenter.invokeAction(
      'com.deepchat.plugins.freefall',
      'runtime.openPermissionGuide',
      {
        permission: 'accessibility',
        openFloatingGuide: true,
        requestSystemRegistration: true
      }
    )
    expect(opened.ok).toBe(true)
    expect(presenter.__mocks.mcpService.requestPluginRuntimePermission).toHaveBeenCalledWith(
      'freefall',
      'accessibility'
    )
    expect(shell.openExternal).toHaveBeenCalledWith(
      'x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility'
    )
    expect(permissionGuideWindow.open).toHaveBeenCalledWith({
      activePermission: 'accessibility',
      snapshot: expect.objectContaining({
        macosVersion: '27.3',
        accessibilityTier: 'protectionOverride',
        screenRecording: 'granted',
        accessibility: 'missing',
        inputMonitoring: 'missing'
      })
    })

    const originalShowItemInFolder = shell.showItemInFolder
    const showItemInFolder = vi.fn()
    ;(shell as unknown as { showItemInFolder: typeof showItemInFolder }).showItemInFolder =
      showItemInFolder
    try {
      const revealed = await presenter.invokeAction(
        'com.deepchat.plugins.freefall',
        'runtime.revealHelper'
      )
      expect(revealed.ok).toBe(true)
      expect(showItemInFolder).toHaveBeenCalledWith(hostAppPath)
    } finally {
      ;(shell as unknown as { showItemInFolder?: typeof showItemInFolder }).showItemInFolder =
        originalShowItemInFolder
    }
  })

  it('cancels an in-flight Freefall permission guide request when Freefall is disabled during registration', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'deepchat-freefall-disable-race-'))
    tempRoots.push(root)
    const userDataPath = path.join(root, 'userData')
    await mkdir(userDataPath, { recursive: true })
    vi.mocked(app.getPath).mockImplementation((name: string) =>
      name === 'userData' ? userDataPath : path.join(root, name)
    )
    const permissionGuideWindow = {
      open: vi.fn().mockResolvedValue(undefined),
      updateSnapshot: vi.fn(),
      refreshLanguage: vi.fn(),
      refreshTheme: vi.fn(),
      close: vi.fn()
    }
    const presenter = await createPluginService('darwin', {
      macosVersion: '27.3',
      permissionGuideWindow
    })
    await presenter.initialize()
    const freefallId = 'com.deepchat.plugins.freefall'
    const now = Date.now()
    ;(presenter as any).store.set('installations', [
      {
        pluginId: freefallId,
        version: '1.0.0',
        path: path.join(process.cwd(), 'plugins', 'freefall'),
        enabled: true,
        trusted: true,
        source: 'deepchat-official',
        installedAt: now,
        updatedAt: now
      }
    ])

    let resolveRegistration!: () => void
    const registrationPending = new Promise<void>((resolve) => {
      resolveRegistration = resolve
    })
    presenter.__mocks.mcpService.requestPluginRuntimePermission.mockImplementationOnce(
      () => registrationPending
    )
    vi.mocked(shell.openExternal).mockResolvedValue(undefined)

    const guidePromise = presenter.invokeAction(freefallId, 'runtime.openPermissionGuide', {
      permission: 'accessibility',
      openFloatingGuide: true,
      requestSystemRegistration: true
    })

    await vi.waitFor(() => {
      expect(presenter.__mocks.mcpService.requestPluginRuntimePermission).toHaveBeenCalledWith(
        'freefall',
        'accessibility'
      )
    })

    const disabled = await presenter.disablePlugin(freefallId)
    expect(disabled.ok).toBe(true)
    expect(permissionGuideWindow.close).toHaveBeenCalled()

    resolveRegistration()
    await expect(guidePromise).resolves.toMatchObject({ ok: true })
    expect(shell.openExternal).not.toHaveBeenCalled()
    expect(permissionGuideWindow.open).not.toHaveBeenCalled()
  })

  it('keeps helper-app permission guidance for non-adapter macOS runtimes', async () => {
    const fixture = await createBundledFixture()
    const presenter = await createPluginService('darwin', fixture.appPath)
    const helperAppPath = path.join(
      fixture.userDataPath,
      'plugins',
      fixture.pluginId,
      'runtime',
      'darwin',
      process.arch,
      'Fixture.app'
    )
    const helperCommand = path.join(helperAppPath, 'Contents', 'MacOS', 'fixture-runtime')
    vi.mocked(shell.openPath).mockResolvedValue('')
    vi.mocked(shell.openExternal).mockResolvedValue(undefined)
    await presenter.enablePlugin(fixture.pluginId)
    ;(presenter as any).refreshRuntime = vi.fn().mockResolvedValue({
      runtimeId: 'fixture-runtime',
      displayName: 'Fixture Runtime',
      state: 'installed',
      command: helperCommand,
      helperAppPath
    })

    const action = await presenter.invokeAction(fixture.pluginId, 'runtime.openPermissionGuide')

    expect(action).toMatchObject({ ok: true })
    expect(shell.openPath).toHaveBeenCalledWith(helperAppPath)
    expect(shell.openExternal).not.toHaveBeenCalled()
  })

  it('parses Windows CUA permission JSON diagnostics', async () => {
    const presenter = await createPluginService('win32')

    const result = (presenter as any).parseRuntimePermissionToolResult(
      'cua-driver.exe',
      JSON.stringify({
        elevated: false,
        integrity_level: 'Medium',
        integrity_level_rid: 8192,
        post_message: true,
        uia: true
      }),
      ''
    )

    expect(result).toMatchObject({
      platform: 'win32',
      accessibility: 'unknown',
      screenRecording: 'unknown',
      postMessage: 'granted',
      uia: 'granted',
      diagnostics: {
        elevated: false,
        integrity_level: 'Medium',
        integrity_level_rid: 8192,
        post_message: true,
        uia: true
      }
    })
    expect(result.error).toBeUndefined()
  })

  it('parses CUA permission text and removes misleading shell hints', async () => {
    const presenter = await createPluginService('darwin')

    const result = (presenter as any).parseRuntimePermissionToolResult(
      '/mock/deepchat-cua-driver',
      '❌ Accessibility: NOT granted.\n✅ Screen Recording: granted.\n',
      ''
    )
    const message = (presenter as any).sanitizePermissionError(
      'Command failed. hint: PowerShell 5.1 strips quotes around JSON field names. Fallback: Command failed.'
    )

    expect(result).toMatchObject({
      accessibility: 'missing',
      screenRecording: 'granted'
    })
    expect(message).not.toContain('PowerShell')
    expect(message).toContain('Fallback: Command failed.')
  })

  it('routes runtime test and retry actions through the supervisor without changing intent', async () => {
    const fixture = await createBundledFixture({ startMode: 'onDemand' })
    const presenter = await createPluginService('darwin', fixture.appPath)
    const enabled = await presenter.enablePlugin(fixture.pluginId)
    expect(enabled.ok, enabled.error).toBe(true)

    const tested = await presenter.invokeAction(fixture.pluginId, 'runtime.test')
    const retried = await presenter.invokeAction(fixture.pluginId, 'runtime.retry')

    expect(tested.ok).toBe(true)
    expect(tested.data).toMatchObject({
      durationMs: expect.any(Number),
      checkedAt: expect.any(Number)
    })
    expect(retried.ok).toBe(true)
    expect(presenter.__mocks.runtimeSupervisor.testRuntime).toHaveBeenCalledWith(
      fixture.pluginId,
      'fixture-runtime'
    )
    expect(presenter.__mocks.runtimeSupervisor.retryRuntime).toHaveBeenCalledWith(
      fixture.pluginId,
      'fixture-runtime'
    )
    expect((await presenter.getPlugin(fixture.pluginId))?.enabled).toBe(true)
  })

  it('reports integrity blocks independently from quarantine lifecycle state', async () => {
    const fixture = await createBundledFixture({ startMode: 'onDemand' })
    const presenter = await createPluginService('darwin', fixture.appPath)
    const enabled = await presenter.enablePlugin(fixture.pluginId)
    expect(enabled.ok, enabled.error).toBe(true)
    presenter.__mocks.runtimeSupervisor.getState.mockReturnValue({
      state: 'quarantined',
      integrityError: 'runtime integrity mismatch',
      quarantine: {
        schemaVersion: 1,
        attemptId: '00000000-0000-4000-8000-000000000001',
        pluginId: fixture.pluginId,
        runtimeId: 'fixture-runtime',
        serverName: 'fixture-runtime',
        fingerprint: {
          value: 'a'.repeat(64),
          pluginId: fixture.pluginId,
          runtimeId: 'fixture-runtime',
          target: 'darwin/arm64',
          binarySha256: 'b'.repeat(64)
        },
        recordedAt: 123
      }
    })

    await expect(presenter.getPlugin(fixture.pluginId)).resolves.toMatchObject({
      mcpServers: [
        {
          serverId: 'fixture-runtime',
          lifecycleState: 'quarantined',
          quarantinedAt: 123,
          integrityError: 'runtime integrity mismatch'
        }
      ]
    })
  })

  it('applies the legacy CUA ownership migration safely and only once', async () => {
    const presenter = await createPluginService('darwin')
    presenter.__mocks.mcpServers['cua-driver'] = {
      type: 'stdio',
      command: '/fixture/cua-driver',
      args: ['mcp', '--no-daemon-relaunch'],
      env: {
        CUA_DRIVER_MCP_MODE: '1',
        CUA_DRIVER_RS_MCP_NO_RELAUNCH: '1'
      },
      enabled: true,
      source: 'plugin',
      sourceId: 'com.deepchat.plugins.cua',
      ownerPluginId: 'com.deepchat.plugins.cua'
    }

    await presenter.initialize()
    await presenter.initialize()

    expect(presenter.__mocks.mcpSettings.removeMcpServer).toHaveBeenCalledOnce()
    expect(presenter.__mocks.mcpSettings.removeMcpServer).toHaveBeenCalledWith('cua-driver')
    expect(presenter.__mocks.mcpServers).not.toHaveProperty('cua-driver')
  })

  it.each([
    { oldEnabled: true, freefallEnabled: undefined, expected: true },
    { oldEnabled: false, freefallEnabled: undefined, expected: false },
    { oldEnabled: true, freefallEnabled: false, expected: false },
    { oldEnabled: false, freefallEnabled: true, expected: true }
  ])(
    'migrates CUA enabled=$oldEnabled with Freefall enabled=$freefallEnabled',
    async ({ oldEnabled, freefallEnabled, expected }) => {
      const oldId = 'com.deepchat.plugins.cua'
      const newId = 'com.deepchat.plugins.freefall'
      const fixture = await createDirectoryFixture({ pluginId: oldId })
      const presenter = await createPluginService('darwin', fixture.appPath)
      const store = (presenter as any).store
      const old = { pluginId: oldId, enabled: oldEnabled, path: fixture.installedRoot }
      store.set('installations', [
        old,
        ...(freefallEnabled === undefined
          ? []
          : [
              {
                pluginId: newId,
                enabled: freefallEnabled,
                path: path.join(fixture.userDataPath, 'plugins', newId)
              }
            ])
      ])
      store.set('resources', [{ pluginId: oldId, kind: 'mcpServer', key: 'cua-driver' }])
      store.set('runtimes', [{ pluginId: oldId, runtimeId: 'cua-driver' }])
      presenter.__mocks.mcpServers['cua-driver'] = { ownerPluginId: oldId }
      await presenter.initialize()
      await presenter.initialize()
      const plugin = await presenter.getPlugin(newId)
      expect(plugin?.enabled).toBe(expected)
      expect(fs.existsSync(fixture.installedRoot)).toBe(false)
      expect(store.get('installations')).not.toContainEqual(
        expect.objectContaining({ pluginId: oldId })
      )
      expect(store.get('resources')).not.toContainEqual(
        expect.objectContaining({ pluginId: oldId })
      )
      expect(store.get('runtimes')).not.toContainEqual(expect.objectContaining({ pluginId: oldId }))
      expect(presenter.__mocks.mcpServers['cua-driver']).toBeUndefined()
      expect(presenter.__mocks.skillService.unregisterPluginSkillsByOwner).toHaveBeenCalledWith(
        oldId
      )
    }
  )

  it('retains the old installation and crash evidence until its daemon can be retired', async () => {
    const pluginId = 'com.deepchat.plugins.cua'
    const runtimeId = 'cua-driver'
    const freefallId = 'com.deepchat.plugins.freefall'
    const fixture = await createDirectoryFixture({ pluginId })
    const presenter = await createPluginService('darwin', fixture.appPath)
    const store = (presenter as any).store
    store.set('installations', [{ pluginId, enabled: true, path: fixture.installedRoot }])
    const key = JSON.stringify([pluginId, runtimeId, runtimeId])
    const sentinel = {
      schemaVersion: 1,
      attemptId: '00000000-0000-4000-8000-000000000001',
      pluginId,
      runtimeId,
      serverName: runtimeId,
      recordedAt: 1,
      fingerprint: {
        value: 'a'.repeat(64),
        pluginId,
        runtimeId,
        target: 'darwin/x64',
        binarySha256: 'b'.repeat(64)
      },
      launchContext: { endpoint: '/tmp/deepchat-cua-42-000000000001.sock', daemonPid: '99' }
    }
    store.set('runtimeSentinels', { [key]: sentinel })
    const adapter = await import('@/plugin/cuaEmbeddedAdapter')
    const recover = vi
      .spyOn(adapter, 'recoverStaleCuaLaunch')
      .mockRejectedValue(new Error('Cannot attest daemon identity'))
    try {
      await presenter.initialize()
      expect(store.get('runtimeSentinels')).toEqual({ [key]: sentinel })
      expect(fs.existsSync(fixture.installedRoot)).toBe(true)
      const blocked = { ok: false, error: expect.stringContaining('migration') }
      await expect(presenter.enablePlugin(freefallId)).resolves.toMatchObject({
        ok: false,
        error: expect.stringContaining('Cannot attest daemon identity')
      })
      await expect(
        presenter.invokeAction(freefallId, 'runtime.checkPermissions')
      ).resolves.toMatchObject(blocked)
      expect(presenter.__mocks.mcpService.checkPluginRuntimePermissions).not.toHaveBeenCalled()
      expect(presenter.__mocks.runtimeSupervisor.registerServer).not.toHaveBeenCalled()
      expect((await presenter.invokeAction(freefallId, 'runtime.getStatus')).ok).toBe(true)
      expect(store.get('installations')).toEqual([
        expect.objectContaining({ pluginId, enabled: true })
      ])
      recover.mockResolvedValue(undefined)
      expect((await presenter.invokeAction(freefallId, 'runtime.retry')).ok).toBe(true)
      expect(recover).toHaveBeenCalledWith(sentinel.launchContext, 'darwin', 'com.wefonk.deepchat')
      expect(store.get('runtimeSentinels')).toEqual({})
      expect(fs.existsSync(fixture.installedRoot)).toBe(false)
      expect((await presenter.getPlugin(freefallId))?.enabled).toBe(true)
      expect((await presenter.invokeAction(freefallId, 'runtime.retry')).ok).toBe(true)
      expect(presenter.__mocks.runtimeSupervisor.retryRuntime).toHaveBeenCalledWith(
        freefallId,
        'freefall'
      )
    } finally {
      recover.mockRestore()
    }
  })

  it('retries a failed legacy migration without blocking unrelated plugins', async () => {
    const fixture = await createBundledFixture()
    const presenter = await createPluginService('darwin', {
      appPath: fixture.appPath,
      arch: 'x64'
    })
    expect((await presenter.enablePlugin(fixture.pluginId)).ok).toBe(true)
    const now = Date.now()
    ;(presenter as any).store.set('installations', [
      ...(presenter as any).store.get('installations'),
      {
        pluginId: 'com.deepchat.plugins.cua',
        version: '1.0.4-beta.3',
        path: '/fixture/legacy-cua',
        enabled: true,
        trusted: true,
        source: 'deepchat-official',
        installedAt: now,
        updatedAt: now
      }
    ])
    vi.clearAllMocks()
    const activatePluginImplementation = (presenter as any).activatePlugin.bind(presenter)
    const activatePlugin = vi
      .spyOn(presenter as any, 'activatePlugin')
      .mockImplementation(async (pluginId: string) => {
        if (pluginId === 'com.deepchat.plugins.cua') {
          return
        }
        await activatePluginImplementation(pluginId)
      })
    presenter.__mocks.mcpServers['cua-driver'] = {
      type: 'stdio',
      command: '/fixture/cua-driver',
      args: ['mcp', '--no-daemon-relaunch'],
      env: { CUA_DRIVER_MCP_MODE: '1' },
      enabled: true,
      source: 'plugin',
      sourceId: 'com.deepchat.plugins.cua',
      ownerPluginId: 'com.deepchat.plugins.cua'
    }
    presenter.__mocks.mcpSettings.removeMcpServer.mockRejectedValueOnce(
      new Error('database unavailable')
    )

    await presenter.initialize()
    expect(presenter.__mocks.runtimeSupervisor.reconcilePlugin).toHaveBeenCalledWith(
      fixture.pluginId
    )
    expect(activatePlugin).toHaveBeenCalledWith(fixture.pluginId)
    expect(activatePlugin).not.toHaveBeenCalledWith('com.deepchat.plugins.cua')
    await presenter.initialize()

    expect(
      presenter.__mocks.mcpSettings.removeMcpServer.mock.calls.filter(
        ([serverName]) => serverName === 'cua-driver'
      )
    ).toHaveLength(2)
    expect(activatePlugin).toHaveBeenCalledWith('com.deepchat.plugins.freefall')
    expect(activatePlugin).not.toHaveBeenCalledWith('com.deepchat.plugins.cua')
    expect(presenter.__mocks.mcpServers['cua-driver']).toBeUndefined()
    expect((presenter as any).store.get('migrations')).toMatchObject({
      'cua-runtime-ownership': 2
    })
  })

  it('persists runtime safety sentinels in the plugin settings store', async () => {
    const presenter = await createPluginService('linux', { arch: 'x64' })
    const safetyStore = presenter.__mocks.runtimeSupervisor.attachSafetyStore.mock.calls[0][0]
    const sentinel = {
      schemaVersion: 1,
      attemptId: '00000000-0000-4000-8000-000000000001',
      pluginId: 'com.deepchat.plugins.cua',
      runtimeId: 'cua-driver',
      serverName: 'cua-driver',
      fingerprint: {
        value: 'a'.repeat(64),
        pluginId: 'com.deepchat.plugins.cua',
        runtimeId: 'cua-driver',
        target: 'linux/x64',
        binarySha256: 'b'.repeat(64)
      },
      recordedAt: Date.now()
    }

    safetyStore.write('cua-key', sentinel)

    expect(safetyStore.read('cua-key')).toEqual(sentinel)
    expect(safetyStore.read('cua-key')).not.toBe(sentinel)
    safetyStore.remove('cua-key')
    expect(safetyStore.read('cua-key')).toBeUndefined()
  })

  it('rejects malformed and duplicate lifecycle declarations before registration', async () => {
    const presenter = await createPluginService('darwin')
    const baseManifest = {
      id: 'com.deepchat.plugins.invalid',
      mcpServers: [
        {
          id: 'duplicate',
          transport: 'stdio',
          command: 'node',
          args: [],
          startMode: 'eager',
          surfaces: ['tools']
        }
      ]
    }

    expect(() =>
      (presenter as any).assertManifestLifecycleContract({
        ...baseManifest,
        mcpServers: [{ ...baseManifest.mcpServers[0], surfaces: 'tools' }]
      })
    ).toThrow('invalid surfaces')
    expect(() =>
      (presenter as any).assertManifestLifecycleContract({
        ...baseManifest,
        mcpServers: [...baseManifest.mcpServers, { ...baseManifest.mcpServers[0] }]
      })
    ).toThrow('duplicate MCP server id')
    expect(() =>
      (presenter as any).assertManifestLifecycleContract({
        ...baseManifest,
        mcpServers: [
          {
            ...baseManifest.mcpServers[0],
            startMode: 'onDemand',
            surfaces: ['tools']
          }
        ]
      })
    ).toThrow('must declare surfaces ["tools"] and a toolCatalog')
    expect(() =>
      (presenter as any).assertManifestLifecycleContract({
        ...baseManifest,
        mcpServers: [{ ...baseManifest.mcpServers[0], id: ' duplicate ' }]
      })
    ).toThrow('invalid id')
  })
})

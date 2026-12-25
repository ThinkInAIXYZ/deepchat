import { randomUUID } from 'node:crypto'
import * as fs from 'node:fs'
import * as os from 'node:os'
import * as path from 'node:path'
import { pathToFileURL } from 'node:url'
import type { RouteDispatcher } from '@/routes'
import { createHeadlessShellAdapterFactory } from '@/app/coreShellAdapters'
import { createCoreComposition, type CoreCompositionControl } from '@/app/coreComposition'
import { DatabaseSecurityService } from '@/app/databaseSecurity'
import { initializeMainDatabaseWithRecovery } from '@/app/databaseStartup'
import { MainShutdownCoordinator } from '@/app/mainShutdownCoordinator'
import { PrivacySettings } from '@/app/privacy'
import { StartupWorkloadCoordinator } from '@/app/startupWorkloadCoordinator'
import { AcpCatalogSettings } from '@/agent/acp/catalog/settings'
import { AgentDatabase } from '@/agent/data/database'
import { migrateConfigStorage } from '@/config/migration'
import { SecretStore } from '@/config/secretStore'
import { createSettingsStore } from '@/config/settingsStore'
import { captureAndScrubStorageProxyEnv } from '@/data/storageProxyConfig'
import { installHeadlessHost } from '@/host/headlessHost'
import type { SecretStorageBackend } from '@/host/ports'
import { createDefaultNodeHostPorts, resolveDefaultUserDataDir } from '@/host/runtime'
import { mainLogger, setMainLoggingEnabled } from '@/logging'
import { McpAppSandboxRegistry } from '@/mcp/apps/sandboxRegistry'
import { McpDatabase } from '@/mcp/data/database'
import { McpSettings } from '@/mcp/settings'
import { proxyConfig } from '@/platform/proxy'
import { ProxySettings } from '@/platform/proxySettings'
import { ProviderDatabase } from '@/provider/data/database'
import { SettingsDatabase } from '@/settings/data/database'
import { SyncImportRecovery } from '@/sync/importRecovery'
import { NativeReplicaRecovery } from '@/sync/replica/nativeRecovery'
import { HeadlessEventFanout } from './eventFanout'
import { createExternalCdpBrowserAdapter } from './externalCdpBrowserAdapter'
import { HeadlessHostCallbackClient } from './hostCallbackClient'
import { HeadlessIpcServer } from './ipcServer'
import { ParentWatchdog } from './parentWatchdog'
import { createAesGcmSecretCrypto } from './secretCrypto'

export interface HeadlessDaemonOptions {
  socketPath: string
  authToken: string
  userDataPath?: string
  appPath?: string
  resourcesPath?: string
  appVersion?: string
  isPackaged?: boolean
  secretKeyBase64?: string
  secretBackend?: SecretStorageBackend
  previewOriginBase?: string
  parentPid?: number
  watchStdin?: boolean
  heartbeatIntervalMs?: number
  maxMissedHeartbeats?: number
  exitOnShutdown?: boolean
  emitLifecycleStdout?: boolean
}

export interface HeadlessDaemonHandle {
  readonly socketPath: string
  readonly core: CoreCompositionControl
  readonly ipcServer: HeadlessIpcServer
  readonly fanout: HeadlessEventFanout
  readonly shutdown: (reason?: string) => Promise<void>
}

function resolveAppVersion(appPath: string): string {
  if (process.env.DEEPCHAT_APP_VERSION?.trim()) {
    return process.env.DEEPCHAT_APP_VERSION.trim()
  }
  try {
    const pkgPath = path.join(appPath, 'package.json')
    if (fs.existsSync(pkgPath)) {
      const parsed = JSON.parse(fs.readFileSync(pkgPath, 'utf8')) as { version?: string }
      if (typeof parsed.version === 'string' && parsed.version.trim()) {
        return parsed.version.trim()
      }
    }
  } catch {
    // ignore
  }
  return '1.2.1-beta.1'
}

function emitStdoutNotice(enabled: boolean, payload: Record<string, unknown>): void {
  if (!enabled) {
    return
  }
  try {
    process.stdout.write(`${JSON.stringify(payload)}\n`)
  } catch {
    // ignore broken stdout pipe
  }
}

export async function startHeadlessCoreDaemon(
  options: HeadlessDaemonOptions
): Promise<HeadlessDaemonHandle> {
  const userDataPath = options.userDataPath ?? resolveDefaultUserDataDir()
  const appPath = options.appPath ?? process.env.DEEPCHAT_APP_PATH?.trim() ?? process.cwd()
  const resourcesPath =
    options.resourcesPath ?? process.env.DEEPCHAT_RESOURCES_PATH?.trim() ?? appPath
  const appVersion = options.appVersion ?? resolveAppVersion(appPath)
  const isPackaged = options.isPackaged ?? process.env.DEEPCHAT_PACKAGED === '1'
  const emitStdout = options.emitLifecycleStdout ?? false
  const exitOnShutdown = options.exitOnShutdown ?? false

  fs.mkdirSync(userDataPath, { recursive: true })

  const fanout = new HeadlessEventFanout()
  const hostCallbacks = new HeadlessHostCallbackClient(fanout)
  const fallbackHost = createDefaultNodeHostPorts({
    userDataPath,
    appPath,
    resourcesPath,
    appVersion,
    isPackaged
  })

  const secretCrypto = options.secretKeyBase64
    ? createAesGcmSecretCrypto(options.secretKeyBase64, options.secretBackend ?? 'nsh-keyring')
    : fallbackHost.secrets

  let coreControl: CoreCompositionControl | undefined
  let database: Awaited<ReturnType<typeof initializeMainDatabaseWithRecovery>> | undefined
  let ipcServer: HeadlessIpcServer
  let watchdog: ParentWatchdog

  const shutdownCoordinator = new MainShutdownCoordinator(
    async () => {
      ipcServer.beginShutdown()
      watchdog.stop()
      let outcome: 'completed' | 'failed' = 'completed'
      try {
        if (coreControl) {
          await coreControl.stopForCleanup()
        } else {
          database?.close()
        }
      } catch {
        outcome = 'failed'
      }
      await ipcServer.close()
      emitStdoutNotice(emitStdout, { type: 'shutdown', pid: process.pid, outcome })
      return outcome
    },
    {
      started: (reason) => mainLogger.emit('app.shutdown.started', { reason }),
      terminal: (observation) => {
        if (observation.outcome === 'failed') {
          mainLogger.emit('app.shutdown.terminal', {
            outcome: 'failed',
            ...(observation.durationMs === undefined ? {} : { durationMs: observation.durationMs }),
            error: { category: 'unknown' }
          })
        } else {
          mainLogger.emit('app.shutdown.terminal', {
            outcome: 'completed',
            ...(observation.durationMs === undefined ? {} : { durationMs: observation.durationMs })
          })
        }
      }
    }
  )

  const performShutdown = async (reason = 'headless-shutdown'): Promise<void> => {
    const claim = await shutdownCoordinator.request(
      reason === 'host-relaunch' ? 'restart' : 'app_quit'
    )
    if (claim) {
      await claim.run(() => {
        if (exitOnShutdown) {
          process.exit(0)
        }
      })
    }
  }

  const hostController = installHeadlessHost({
    userDataPath,
    appPath,
    resourcesPath,
    appVersion,
    isPackaged,
    secrets: secretCrypto,
    dialog: hostCallbacks.createDialogPort(fallbackHost.dialog),
    shell: hostCallbacks.createShellPort(fallbackHost.shell),
    clipboard: hostCallbacks.createClipboardPort(fallbackHost.clipboard),
    previewOrigin: hostCallbacks.createPreviewOriginPort(options.previewOriginBase),
    nativeBridge: hostCallbacks.createNativeBridgePort(),
    onQuit: () => {
      void performShutdown('host-quit')
    },
    onRelaunch: () => {
      void hostCallbacks
        .request('app.relaunch', {}, { capability: 'lifecycle' })
        .catch(() => {})
        .finally(() => {
          void performShutdown('host-relaunch')
        })
    }
  })

  watchdog = new ParentWatchdog({
    parentPid: options.parentPid,
    watchStdin: options.watchStdin,
    heartbeatIntervalMs: options.heartbeatIntervalMs,
    maxMissedHeartbeats: options.maxMissedHeartbeats,
    hardExitTimeoutMs: exitOnShutdown ? 30_000 : 0,
    sendPing: () => ipcServer.sendPingToAll(),
    hasActiveClients: () => fanout.listClients().length > 0,
    onShutdown: (reason) => performShutdown(reason)
  })

  ipcServer = new HeadlessIpcServer({
    socketPath: options.socketPath,
    authToken: options.authToken,
    coreVersion: appVersion,
    fanout,
    hostCallbacks,
    onPowerEvent: (event) => hostController.emitPowerEvent(event),
    onShutdownRequested: (reason) => performShutdown(reason),
    onClientAuthenticated: () => watchdog.noteClientAuthenticated(),
    onClientPong: () => watchdog.notePong()
  })

  let resolveReady!: () => void
  let rejectReady!: (error: Error) => void
  const readyPromise = new Promise<void>((resolve, reject) => {
    resolveReady = resolve
    rejectReady = reject
  })
  // Prevent unhandled rejection when startup fails before any client calls req.
  readyPromise.catch(() => {})
  ipcServer.setReadyGate(readyPromise)

  await ipcServer.listen()
  watchdog.start()
  emitStdoutNotice(emitStdout, {
    type: 'listening',
    socket: options.socketPath,
    pid: process.pid
  })

  try {
    await SyncImportRecovery.recover(userDataPath)
    const settingsStore = createSettingsStore()
    setMainLoggingEnabled(settingsStore.get<boolean>('loggingEnabled') ?? false)
    const secretStore = new SecretStore(settingsStore)
    const privacySettings = new PrivacySettings(settingsStore)
    const proxySettings = new ProxySettings(settingsStore)
    const mcpSettings = new McpSettings(secretStore)
    const mcpAppSandboxRegistry = new McpAppSandboxRegistry()
    const acpCatalogSettings = new AcpCatalogSettings({ mcpSettings })
    const databaseSecurityService = new DatabaseSecurityService()
    const startupUi = hostCallbacks.createDatabaseStartupUiPort()

    database = await initializeMainDatabaseWithRecovery({
      security: databaseSecurityService,
      splash: startupUi,
      observe: (observation) => {
        const context = {
          ...(observation.durationMs === undefined ? {} : { durationMs: observation.durationMs }),
          repairAttempted: observation.repairAttempted,
          schemaDiagnosis: observation.schemaDiagnosis,
          repairableIssueCount: observation.repairableIssueCount,
          manualIssueCount: observation.manualIssueCount
        }
        if (observation.outcome === 'failed') {
          mainLogger.emit('database.initialization.terminal', {
            ...context,
            outcome: 'failed',
            error: observation.error
          })
        } else {
          mainLogger.emit('database.initialization.terminal', {
            ...context,
            outcome: 'completed'
          })
        }
      }
    })

    const startupDatabase = database
    await databaseSecurityService.migrateLegacyEncryption({
      getDatabasePath: () => startupDatabase.getDatabasePath(),
      getDatabasePassword: () => startupDatabase.getDatabasePassword(),
      checkpointAndClose: () => {
        startupDatabase.getDatabase().pragma('wal_checkpoint(TRUNCATE)')
        startupDatabase.close()
      },
      close: () => startupDatabase.close(),
      reopenWithPassword: (password) => startupDatabase.reopenWithPassword(password),
      isOpen: () => startupDatabase.getDatabase().open
    })

    await NativeReplicaRecovery.recover(userDataPath, startupDatabase.getDatabase())
    const settingsDatabase = new SettingsDatabase(database)
    const providerDatabase = new ProviderDatabase(database)
    const mcpDatabase = new McpDatabase(database)
    const agentDatabase = new AgentDatabase(database)
    const configMigration = migrateConfigStorage({
      database: settingsDatabase,
      providerDatabase,
      mcpDatabase,
      agentDatabase,
      settings: settingsStore,
      mcpSettings: mcpSettings.getMigrationSnapshot(),
      acpCatalog: acpCatalogSettings.getMigrationSnapshot(),
      userDataPath
    })
    settingsStore.attachDatabase(settingsDatabase)
    mcpSettings.connectDatabase(mcpDatabase)
    acpCatalogSettings.connectDatabase(agentDatabase)
    if (configMigration.appVersionChanged) {
      mcpSettings.onUpgrade(configMigration.previousAppVersion)
    }
    proxyConfig.initFromConfig(proxySettings.getMode(), proxySettings.getCustomUrl())

    const startupWorkloadCoordinator = new StartupWorkloadCoordinator()
    const startupRunId = startupWorkloadCoordinator.createRun('main')
    const browserAdapter = createExternalCdpBrowserAdapter({
      userDataPath,
      emitEvent: (name, payload) => {
        fanout.broadcast('deepchat:event', { name, payload })
      }
    })
    let emittedReady = false
    const markRoutesReady = (dispatcher: RouteDispatcher): void => {
      if (emittedReady) {
        return
      }
      emittedReady = true
      ipcServer.bindRouteDispatcher(dispatcher)
      resolveReady()
      emitStdoutNotice(emitStdout, {
        type: 'ready',
        socket: options.socketPath,
        pid: process.pid,
        version: appVersion
      })
    }
    const shellAdapters = createHeadlessShellAdapterFactory({
      host: hostController.ports,
      sink: fanout,
      browserAutomation: browserAdapter,
      onRoutesReady: markRoutesReady
    })

    coreControl = await createCoreComposition({
      host: hostController.ports,
      shell: shellAdapters,
      previousAppVersion: configMigration.previousAppVersion,
      settingsStore,
      secretStore,
      privacySettings,
      proxySettings,
      mcpSettings,
      mcpAppSandboxRegistry,
      acpCatalogSettings,
      database,
      settingsDatabase,
      providerDatabase,
      agentDatabase,
      databaseSecurityService,
      startupWorkloadCoordinator,
      startupRunId,
      requestUpdateInstall: async (installAction) => {
        installAction()
      },
      bindControl: (control) => {
        coreControl = control
      }
    })

    markRoutesReady(coreControl.routeDispatcher)

    return {
      socketPath: options.socketPath,
      core: coreControl,
      ipcServer,
      fanout,
      shutdown: performShutdown
    }
  } catch (error) {
    if (
      coreControl &&
      (coreControl.getCoreStatus().lifecycleState === 'stopping' ||
        coreControl.getCoreStatus().lifecycleState === 'stopped')
    ) {
      return {
        socketPath: options.socketPath,
        core: coreControl,
        ipcServer,
        fanout,
        shutdown: performShutdown
      }
    }
    rejectReady(error instanceof Error ? error : new Error(String(error)))
    watchdog.stop()
    await ipcServer.close()
    if (coreControl) {
      await coreControl.stopForCleanup()
    } else {
      database?.close()
    }
    throw error
  }
}

interface ParsedCliArgs {
  socketPath?: string
  userDataPath?: string
  appPath?: string
  resourcesPath?: string
  previewOriginBase?: string
  parentPid?: number
  watchStdin: boolean
  authStdin: boolean
}

function parseCliArgs(argv: readonly string[]): ParsedCliArgs {
  const result: ParsedCliArgs = {
    watchStdin: false,
    authStdin: false
  }
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]
    const next = argv[i + 1]
    if (arg === '--socket' && next) {
      result.socketPath = next
      i += 1
    } else if (arg === '--user-data' && next) {
      result.userDataPath = next
      i += 1
    } else if (arg === '--app-path' && next) {
      result.appPath = next
      i += 1
    } else if (arg === '--resources-path' && next) {
      result.resourcesPath = next
      i += 1
    } else if (arg === '--preview-origin' && next) {
      result.previewOriginBase = next
      i += 1
    } else if (arg === '--parent-pid' && next) {
      const parsed = Number.parseInt(next, 10)
      if (Number.isInteger(parsed) && parsed > 1) {
        result.parentPid = parsed
      }
      i += 1
    } else if (arg === '--watch-stdin') {
      result.watchStdin = true
    } else if (arg === '--auth-stdin') {
      result.authStdin = true
    }
  }
  return result
}

async function readBootstrapSecretsFromStdin(): Promise<{
  authToken?: string
  secretKeyBase64?: string
  secretBackend?: SecretStorageBackend
}> {
  return await new Promise((resolve, reject) => {
    let buffer = ''
    const onData = (chunk: Buffer | string) => {
      buffer += typeof chunk === 'string' ? chunk : chunk.toString('utf8')
      const newline = buffer.indexOf('\n')
      if (newline >= 0) {
        cleanup()
        const line = buffer.slice(0, newline).trim()
        try {
          const parsed = JSON.parse(line) as {
            authToken?: string
            secretKeyBase64?: string
            secretBackend?: SecretStorageBackend
          }
          resolve(parsed)
        } catch (error) {
          reject(error instanceof Error ? error : new Error('Invalid auth-stdin bootstrap JSON'))
        }
      }
    }
    const onEnd = () => {
      cleanup()
      reject(new Error('stdin closed before auth-stdin bootstrap payload was received'))
    }
    const timer = setTimeout(() => {
      cleanup()
      reject(new Error('Timed out waiting for auth-stdin bootstrap payload'))
    }, 5_000)
    const cleanup = () => {
      clearTimeout(timer)
      process.stdin.off('data', onData)
      process.stdin.off('end', onEnd)
    }
    process.stdin.on('data', onData)
    process.stdin.once('end', onEnd)
    process.stdin.resume()
  })
}

async function runCliEntrypoint(): Promise<void> {
  const args = parseCliArgs(process.argv.slice(2))
  // Capture and immediately scrub Rust StorageProxy address & auth token before any child spawns.
  captureAndScrubStorageProxyEnv()

  // Read sensitive bootstrap credentials and immediately scrub them from process.env
  // so no child process (MCP, PTY, dim-host, workers) can inherit them.
  let authToken = process.env.DEEPCHAT_CORE_AUTH_TOKEN?.trim() || ''
  delete process.env.DEEPCHAT_CORE_AUTH_TOKEN

  let secretKeyBase64 = process.env.DEEPCHAT_HOST_SECRET_KEY?.trim() || undefined
  delete process.env.DEEPCHAT_HOST_SECRET_KEY

  let secretBackend = (process.env.DEEPCHAT_HOST_SECRET_BACKEND?.trim() || undefined) as
    | SecretStorageBackend
    | undefined
  delete process.env.DEEPCHAT_HOST_SECRET_BACKEND

  if (args.authStdin) {
    const stdinBootstrap = await readBootstrapSecretsFromStdin()
    if (stdinBootstrap.authToken?.trim()) {
      authToken = stdinBootstrap.authToken.trim()
    }
    if (stdinBootstrap.secretKeyBase64?.trim()) {
      secretKeyBase64 = stdinBootstrap.secretKeyBase64.trim()
    }
    if (stdinBootstrap.secretBackend) {
      secretBackend = stdinBootstrap.secretBackend
    }
  }

  if (!authToken) {
    throw new Error(
      'Missing auth token: provide DEEPCHAT_CORE_AUTH_TOKEN env var or --auth-stdin JSON payload'
    )
  }

  const defaultSocket =
    process.platform === 'win32'
      ? `\\\\.\\pipe\\deepchat-core-${randomUUID()}`
      : path.join(os.tmpdir(), `deepchat-core-${process.pid}`, 'core.sock')

  await startHeadlessCoreDaemon({
    socketPath: args.socketPath ?? defaultSocket,
    authToken,
    userDataPath: args.userDataPath,
    appPath: args.appPath,
    resourcesPath: args.resourcesPath,
    previewOriginBase: args.previewOriginBase,
    parentPid: args.parentPid,
    watchStdin: args.watchStdin,
    exitOnShutdown: true,
    emitLifecycleStdout: true,
    secretKeyBase64,
    secretBackend
  })
}

const isDirectExecution =
  typeof process.argv[1] === 'string' &&
  pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url

if (isDirectExecution) {
  runCliEntrypoint().catch((error) => {
    process.stderr.write(
      `[HeadlessCore] Fatal startup error: ${error instanceof Error ? error.stack || error.message : String(error)}\n`
    )
    process.exit(1)
  })
}

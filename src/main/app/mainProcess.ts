import { electronApp } from '@electron-toolkit/utils'
import { app, nativeTheme } from 'electron'
import { createSettingsStore } from '@/config/settingsStore'
import { getStoredTheme } from '@/desktop/settings'
import { SecretStore } from '@/config/secretStore'
import { DatabaseSecurityService } from './databaseSecurity'
import { proxyConfig } from '@/platform/proxy'
import type { StartupWorkloadCoordinator } from '@/app/startupWorkloadCoordinator'
import { createMainProcessControl, type MainProcessControl } from './composition'
import { initializeMainDatabaseWithRecovery } from './databaseStartup'
import { registerProtocols } from './protocols'
import { McpAppSandboxRegistry } from '@/mcp/apps/sandboxRegistry'
import { SplashWindow } from './splashWindow'
import { PrivacySettings } from './privacy'
import { ProxySettings } from '@/platform/proxySettings'
import { McpSettings } from '@/mcp/settings'
import { AcpCatalogSettings } from '@/agent/acp/catalog/settings'
import { SettingsDatabase } from '@/settings/data/database'
import { migrateConfigStorage } from '@/config/migration'
import { ProviderDatabase } from '@/provider/data/database'
import { McpDatabase } from '@/mcp/data/database'
import { AgentDatabase } from '@/agent/data/database'
import { mainLogger, setMainLoggingEnabled } from '@/logging'
import { SyncImportRecovery } from '../sync/importRecovery'
import { NativeReplicaRecovery } from '../sync/replica/nativeRecovery'

export type { MainProcessControl } from './composition'

export async function startMainProcess(
  startupWorkloadCoordinator: StartupWorkloadCoordinator,
  startupRunId: string,
  requestUpdateInstall: (installAction: () => void) => Promise<void>
): Promise<MainProcessControl | undefined> {
  const splashWindow = new SplashWindow()
  let mainProcess: MainProcessControl | undefined
  let database: Awaited<ReturnType<typeof initializeMainDatabaseWithRecovery>> | undefined

  try {
    electronApp.setAppUserModelId('com.wefonk.deepchat')
    const userDataPath = app.getPath('userData')
    const earlySplash = (await SyncImportRecovery.hasPending(userDataPath))
      ? splashWindow.create().catch(() => {
          console.warn('Startup splash unavailable during import recovery')
        })
      : undefined
    await SyncImportRecovery.recover(userDataPath)
    const settingsStore = createSettingsStore()
    nativeTheme.themeSource = getStoredTheme(settingsStore)
    await earlySplash
    await splashWindow.create()
    setMainLoggingEnabled(settingsStore.get<boolean>('loggingEnabled') ?? false)
    const secretStore = new SecretStore(settingsStore)
    const privacySettings = new PrivacySettings(settingsStore)
    const proxySettings = new ProxySettings(settingsStore)
    const mcpSettings = new McpSettings(secretStore)
    const mcpAppSandboxRegistry = new McpAppSandboxRegistry()
    const acpCatalogSettings = new AcpCatalogSettings({ mcpSettings })
    const databaseSecurityService = new DatabaseSecurityService()
    const securityStatus = databaseSecurityService.getStatus()
    splashWindow.showDatabaseUnlockProgress(
      {
        active: securityStatus.enabled,
        safeStorageAvailable: securityStatus.safeStorageAvailable
      },
      { skipDelay: securityStatus.enabled }
    )
    database = await initializeMainDatabaseWithRecovery({
      security: databaseSecurityService,
      splash: splashWindow,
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
    if (
      startupDatabase.getDatabasePassword() &&
      !(await splashWindow.showDatabaseMigrationNotice(startupDatabase.getDatabasePath()))
    ) {
      startupDatabase.close()
      await splashWindow.close()
      return
    }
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
    splashWindow.showDatabaseUnlockProgress({
      active: false,
      safeStorageAvailable: databaseSecurityService.getStatus().safeStorageAvailable
    })
    await NativeReplicaRecovery.recover(app.getPath('userData'), startupDatabase.getDatabase())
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
      userDataPath: app.getPath('userData')
    })
    settingsStore.attachDatabase(settingsDatabase)
    mcpSettings.connectDatabase(mcpDatabase)
    acpCatalogSettings.connectDatabase(agentDatabase)
    if (configMigration.appVersionChanged) {
      mcpSettings.onUpgrade(configMigration.previousAppVersion)
    }
    proxyConfig.initFromConfig(proxySettings.getMode(), proxySettings.getCustomUrl())
    await registerProtocols(mcpAppSandboxRegistry)

    mainProcess = await createMainProcessControl({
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
      requestUpdateInstall,
      onWindowCreated: (isMainWindow) => splashWindow.handleWindowCreated(isMainWindow),
      splash: splashWindow,
      bindControl: (control) => {
        mainProcess = control
      }
    })

    await splashWindow.close()
    return mainProcess
  } catch (error) {
    await splashWindow.close()
    if (mainProcess) {
      await mainProcess.stopForCleanup()
    } else {
      database?.close()
    }
    throw error
  }
}

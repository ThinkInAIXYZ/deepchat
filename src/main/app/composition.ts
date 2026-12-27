import { DimMediaFiles } from '@/agent/dim/mediaFiles'
import { DimHtmlRender } from '@/agent/dim/htmlRender'
import { ModelType } from '@shared/model'
import { resolveToolMode } from '@shared/toolMode'
import { registerNativeMediaCache } from '@/platform/nativeMediaCache'
import { createDimSessionReferenceSource } from '@/agent/dim/sessionReferences'
import { createAcpCompatibilityDependencies } from '@/agent/acp/compatibility/dependencies'
import { createDeepChatOutputProjection } from '@/session/outputProjection'
import { createSessionStatusProjection } from '@/session/sessionStatusProjection'
import { DesktopSessionState } from '@/session/desktopSessionState'
import { SyncSessionActivity } from '@/sync/sessionActivity'
import { DimProfileBackups, DimProfileRecoveryError } from '@/agent/dim/profileBackups'
import type { DeepChatInternalSessionUpdate } from '@/agent/shared/sessionUpdates'
import { SyncReplicaStore } from '@/sync/replica/store'
import { SyncReplicaNative } from '@/sync/replica/native'
import { NativeReplicaRecovery } from '@/sync/replica/nativeRecovery'
import type { SyncBatch } from '@shared/contracts/syncReplica'
import { SyncReplicaEndpoint } from '@/sync/replica/endpoint'
import { AutomaticSync } from '@/sync/replica/automatic'
import { SyncPeerService } from '../sync/peer'
import { createSyncPeerRoutes } from '../sync/peer/routes'
import { NowledgeMemConnections } from '@/nowledgeMem'
import { NOWLEDGE_PLUGIN_ID } from '@shared/types/nowledgeMemPlugin'
import { CUA_PLUGIN_ID, FREEFALL_PLUGIN_ID } from '@shared/types/plugin'
import logger from '@shared/logger'
import {
  mainLogger,
  reportMainStartupComponentFailure,
  reportNativeMainError,
  setMainLoggingEnabled
} from '@/logging'
import {
  classifyMainLogError,
  type MainLogShutdownReason,
  type MainLogStartupComponent,
  type MainLogStartupComponentFailureCategory
} from '@/logging/mainLogEvents'
import { projectEnvironmentsChangedEvent } from '@shared/contracts/events/project.events'
import {
  approvalClosedEvent,
  approvalRequestedEvent,
  liveDelegationChangedEvent,
  sessionsTapeInspectorHeadChangedEvent,
  sessionsUpdatedEvent
} from '@shared/contracts/events'
import path from 'path'
import { pathToFileURL } from 'node:url'
import { DialogService } from '../desktop/dialog'
import { safeStorage, app, ipcMain, webContents as electronWebContents } from 'electron'
import { DEEPCHAT_EVENT_CHANNEL } from '@shared/contracts/channels'
import { createDeepchatEventEnvelope, type DeepchatEventName } from '@shared/contracts/events'
import { optimizer } from '@electron-toolkit/utils'
import { WindowPresenter } from '../desktop/window'
import { PluginSettingsWindow } from '../desktop/pluginSettingsWindow'
import { FreefallPermissionGuideWindow } from '../desktop/freefallPermissionGuideWindow'
import {
  parseFreefallPermissionsSnapshot,
  resolveMacosAccessibilityTier
} from '@shared/freefallPermissions'
import { ShortcutPresenter } from '../desktop/shortcut'
import type { FileServicePort } from '@shared/types/file'
import type { ToolchainKind } from '@shared/types/toolchains'
import type { WorkspaceServicePort } from '@shared/types/workspace'
import type { AssistantMessageBlock } from '@shared/types/agent-interface'
import { projectFinalAssistantAnswer } from '@shared/lib/assistantDeliverySegments'
import { readRunStopReason } from '@shared/lib/runStopReason'
import type { SkillMetadataSnapshotPort, SkillServicePort } from '@shared/types/skill'
import type { SkillSyncServicePort } from '@shared/types/skillSync'
import type { IConversationExporter } from '../exporter/interface'
import type {
  IShortcutPresenter,
  IWindowPresenter,
  IYoBrowserPresenter
} from '@shared/types/desktop'
import type { DialogServicePort } from '@shared/types/dialog'
import type { KnowledgeServicePort } from '@shared/types/knowledge'
import { ProviderRuntime } from '../provider'
import { AgentInvocationAdmission } from '@/agent/invocationAdmission'
import { ProviderImportService } from '../provider/providerImportService'
import { ProviderDatabase } from '../provider/data/database'
import { createProviderRoutes } from '../provider/routes'
import { CODEX_RETIRED_NOTICE_PENDING_KEY, ProviderSettings } from '../provider/settings'
import type { SettingsStore } from '../config/settingsStore'
import type { SecretStore } from '../config/secretStore'
import { providerDbLoader } from '../provider/providerDbLoader'
import { AcpProvider } from '../provider/providers/acpProvider'
import { proxyConfig, ProxyMode } from '../platform/proxy'
import { DeviceService } from '../device'
import { UpgradeService } from '../upgrade'
import { UpdateSettings } from '../upgrade/settings'
import { FileService } from '../file'
import { getShellEnvironment } from '@/agent/shared/process/shellEnvHelper'
import { mergeDetectionEnv, noteNodeDemandFromMcp, ToolchainService } from '@/toolchains'
import { ToolchainResolutionError } from '@/toolchains/errors'
import { createToolchainRoutes } from '@/toolchains/routes'
import { AttachmentCapabilityRouter } from '@/ocr/attachmentCapabilityRouter'
import { OcrRuntimeService } from '@/ocr/ocrRuntimeService'
import { OcrSettings } from '@/ocr/ocrSettings'
import { createOcrRoutes } from '@/ocr/routes'
import { McpService } from '../mcp'
import { ImportMode, SyncService, type SyncImportDatabasePort } from '../sync'
import { SyncSettings } from '../sync/settings'
import { DeeplinkService } from '../deeplink'
import { createDeeplinkActions } from '../deeplink/actions'
import { NotificationService } from '../desktop/notification'
import {
  AggregatedWindowNotificationDiagnostics,
  ElectronWindowNotificationTargets,
  WindowNotificationRouter,
  createNotificationRoutes,
  type SemanticNotificationPublisher
} from '../notifications'
import { DesktopSettings } from '../desktop/settings'
import { FontSettings } from '../desktop/fontSettings'
import { TabPresenter } from '../desktop/tab'
import { DesktopSessionBinding } from '@/desktop/sessionBinding'
import { TrayPresenter } from '../desktop/tray'
import { OAuthService } from '../provider/auth'
import { CHATGPT_PROVIDER_ID } from '../provider/auth/chatgpt/constants'

import { FloatingButtonPresenter } from '../desktop/floatingButton'
import { YoBrowserPresenter } from '../desktop/browser/YoBrowserPresenter'
import { ComputerUsePreviewPresenter } from '@/desktop/computerUse/ComputerUsePreviewPresenter'
import { AgentPreviewCoordinator } from '@/desktop/preview/AgentPreviewCoordinator'
import { KnowledgeService } from '../knowledge'
import { WorkspaceService } from '../workspace'
import { FileWatcherService } from '../platform/fileWatcher'
import { LoggingService } from './logging'
import { RendererPerformanceLogService } from './rendererPerformanceLogService'
import type { PrivacySettings } from './privacy'
import type { ProxySettings } from '@/platform/proxySettings'
import type { McpSettings } from '@/mcp/settings'
import type { McpAppSandboxRegistry } from '@/mcp/apps/sandboxRegistry'
import type { AcpCatalogSettings } from '@/agent/acp/catalog/settings'
import { ToolService } from '../tool'
import { createToolRoutes } from '../tool/routes'
import { createSkillRoutes } from '../skill/routes'
import { createMcpRoutes } from '../mcp/routes'
import { createRemoteRoutes } from '../remote/routes'
import { createSchedulerRoutes } from '../scheduler/routes'
import { createMemoryRoutes } from '../memory/routes'
import { createDesktopRoutes } from '../desktop/routes'
import { createFileRoutes } from '../file/routes'
import { createKnowledgeRoutes } from '../knowledge/routes'
import { KnowledgeSettings } from '@/knowledge/settings'
import { PromptSettings } from '@/agent/promptSettings'
import { AgentSettings } from '@/agent/settings'
import { AgentLifecycleGate } from '@/agent/lifecycleGate'
import { SessionDeletionGate } from '@/session/deletionGate'
import { emitAcpAgentModelsChanged, emitAgentCatalogChanged } from '@/app/agentEvents'
import { emitModelsChanged } from '@/provider/eventPublishers'
import { createWorkspaceRoutes } from '../workspace/routes'
import { createDeviceRoutes } from '../device/routes'
import { createOnboardingRoutes } from '../onboarding/routes'
import { createUpgradeRoutes } from '../upgrade/routes'
import { createSyncRoutes } from '../sync/routes'
import { SyncHostService } from '../sync/host'
import { createSyncHostRoutes } from '../sync/host/routes'
import { createPlatformRoutes } from '../platform/routes'
import { createHookRoutes } from '../hook/routes'
import { createAppSettingsRoutes } from './settingsRoutes'
import { createAppRoutes } from './routes'
import { registerClipboardIpc } from './clipboardIpc'
import { createRendererIpcAuthorizer } from './rendererIpcSecurity'
import { ApprovalBroker, createApprovalRoutes } from '@/approval'
import {
  CommandPermissionService,
  FilePermissionService,
  SettingsPermissionService,
  ToolPermissionBroker
} from '../tool/permission'
import type { AgentToolDependencies } from '../tool/runtimePorts'

import { ConversationExporterService } from '../exporter'
import { createExporterRoutes } from '../exporter/routes'
import { SkillService } from '../skill'
import type { SkillSessionStatePort } from '../skill'
import { SkillSettings } from '../skill/settings'
import { SkillSyncService } from '../skill/sync'
import { SkillExecutionAuthorityResolver } from '../skill/skillExecutionAuthority'
import { HookService } from '../hook'
import { HookSettings } from '../hook/config'
import { SchedulerService, createCronJobRunSessionStarter } from '../scheduler'
import { AgentManager } from '@/agent/manager/agentManager'
import { createDeepChatAgentBackend } from '@/agent/manager/deepChatAgentBackend'
import { createDirectAcpAgentBackend } from '@/agent/manager/directAcpAgentBackend'
import { AppSessionService } from '@/agent/shared/appSessionService'
import { createSessionData } from '@/session/data'
import { MemoryDatabase } from '@/memory/data/database'
import { toAppSessionId } from '@/agent/shared/agentSessionIds'
import { resolveAssistantModelSelection } from '@/agent/shared/assistantModelSelection'
import { AgentUnavailableError } from '@/agent/shared/agentCatalogCodec'
import { resolveAcpAgentAlias } from '@shared/utils/acpAgentAlias'
import { SessionQuery } from '@/session/query'
import { SessionAssignmentPolicy } from '@/session/assignmentPolicy'
import { sanitizeGenerationSettings } from '@/agent/shared/generationSettings'
import { SessionAssignment } from '@/session/assignment'
import { SessionDeletion } from '@/session/deletion'
import { SessionTranscriptMutations } from '@/session/transcriptMutations'
import { SessionTurn } from '@/session/turn'
import { SessionLifecycle } from '@/session/lifecycle'
import { createDimAgent } from '@/agent/dim/createDimAgent'
import { DimRuntimeSupervisor } from '@/agent/dim/runtimeSupervisor'
import { DimProductGateway, dimContextFinalize } from '@/agent/dim/productGateway'
import { DimProductTools } from '@/agent/dim/productTools'
import { DimProductContext } from '@/agent/dim/productContext'
import { DimPluginHooks } from '@/agent/dim/pluginHooks'
import { DimSkillCatalog } from '@/agent/dim/skillCatalog'
import { DimSkillContext } from '@/agent/dim/skillContext'
import { DimModelCatalog } from '@/agent/dim/modelCatalog'
import { DimModelBridge } from '@/agent/dim/modelBridge'
import { DimEmbeddingModels } from '@/agent/dim/embeddingModels'
import { DimDecisions } from '@/agent/dim/decisions'
import { DimAuxiliaryModels } from '@/agent/dim/auxiliaryModels'
import { DimMediaModels } from '@/agent/dim/mediaModels'
import { DimModality } from '@/agent/dim/modality'
import { DimProviderCredentials } from '@/agent/dim/providerCredentials'
import { DimContent } from '@/agent/dim/content'
import { DimTimelineInspector } from '@/agent/dim/timelineInspector'
import { DimScopes } from '@/agent/dim/scopes'
import { DimLegacySource } from '@/agent/dim/legacySource'
import { DimInputPreparation } from '@/agent/dim/inputPreparation'
import { createDimMemoryRuntime } from '@/agent/dim/memoryRuntime'
import { createDimDesktopTools } from './dimDesktopTools'
import { createDimToolReview } from '@/agent/dim/review/toolReview'
import { createDimRuntimeDiagnostic } from '@/agent/dim/runtimeDiagnostics'
import { AgentToolManager } from '@/tool/agentTools/agentToolManager'
import { DimToolCatalog } from '@/agent/dim/toolCatalog'
import { nativeMcpStdio } from '@/mcp/nativeStdio'
import { RuntimeHelper } from '@/lib/runtimeHelper'
import { createDesktopTranscriptRuntime } from '@/session/desktopTranscriptRuntime'
import { AcpAgentRuntime } from '@/agent/acp/instance'
import { createAcpRuntimeOwner } from '@/agent/acp/createRuntimeOwner'
import { createAcpRoutes } from '@/agent/acp/routes'
import { AcpSessionPersistence } from '@/agent/acp/runtime'
import type { MemoryIngestionDrainOutcome } from '@/memory/session/memoryIngestionObserver'
import { MemoryService, isSafeAgentId, type MemoryServicePort } from '../memory'
import { createMemoryVectorStorePaths, MemoryVectorStore } from '../memory/infra/memoryVectorStore'
import { ProjectService } from '../project'
import { ProjectDatabase } from '@/project/data/database'
import { SettingsDatabase } from '@/settings/data/database'
import { SchedulerDatabase } from '@/scheduler/data/database'
import { AppDatabase } from '@/app/data/database'
import { createOrchestrationRoutes } from '@/orchestration/routes'
import { OrchestrationCapabilityResolver } from '@/orchestration/capability'
import { LiveDelegationDatabase } from '@/orchestration/data/database'
import { LiveDelegationRepository } from '@/orchestration/liveDelegationRepository'
import {
  LiveDelegationService,
  type LiveDelegationLifecycleObservation
} from '@/orchestration/liveDelegationService'
import { LiveDelegationSafetyCoordinator } from '@/orchestration/liveDelegationSafety'
import { LiveDelegationConsentAuthority } from '@/orchestration/liveDelegationConsent'
import { TaskContractService } from '@/tape/application/taskContractService'
import { TaskEvaluationService } from '@/tape/application/taskEvaluationService'
import { TapeInspectorHeadWatcher } from '@/tape/application/traceInspectorHeadWatcher'
import { createProjectRoutes } from '../project/routes'
import { RemoteService } from '../remote'
import type { RemoteServiceLike } from '../remote/ports'
import { PluginService, type PluginServicePort } from '../plugin'
import { createPluginRoutes } from '../plugin/routes'
import { PluginRuntimeSupervisor } from '../plugin/runtimeSupervisor'
import { AgentRepository } from '../agent/repository'
import { AgentDatabase } from '@/agent/data/database'
import { DeepChatDefaults, resolveAutoCompactionTriggerPercent } from '@/agent/agentDefaults'
import { CommandShellService } from '@/agent/shared/process/commandShellService'
import { createDimShellSettings } from '@/agent/dim/execShell'
import { AgentTraceSettings } from '../agent/traceSettings'
import type { MainDatabase } from '../data/mainDatabase'
import {
  DatabaseSecurityService,
  type DatabaseSecurityMigrationDatabasePort
} from './databaseSecurity'
import {
  normalizeDeepChatSubagentSlots,
  resolveDeepChatSubagentCapability
} from '@shared/lib/deepchatSubagents'
import { DEFAULT_DISABLED_AGENT_TOOLS } from '@shared/agentTools'
import { composeSubagentAuthority } from '@/session/subagentAuthority'
import type {
  AcpAsLlmProviderSessionControlPort,
  AcpProviderAdminPort,
  ProviderCatalogPort
} from '../provider/ports'
import type { SessionPermissionPort, SessionUiPort } from '../session/contracts'
import {
  isStartupWorkloadCancellation,
  scheduleObservedStartupTask,
  StartupWorkloadCoordinator
} from '../app/startupWorkloadCoordinator'
import type { StartupWorkloadTaskContext } from '../app/startupWorkloadCoordinator'
import { LegacyChatImportService } from './startupMigrations/legacyChatImportService'
import { UsageStatsService } from '../session/usageStatsService'
import type { SessionDataMigrationSQLitePort } from './startupMigrations/sessionDataMigrations'
import { SessionHistorySearch } from '@/session/sessionHistorySearch'
import { SessionTranslation } from '@/session/sessionTranslation'
import { createSessionRoutes } from '@/session/routes'
import { createAgentRoutes } from '@/agent/routes'
import { createPromptRoutes } from '@/agent/promptRoutes'
import { createSkillExecutionAuthorityTapePort } from '@/tape/application/capabilityAdapters'
import { AgentSessionExportService } from '../exporter/agentSessionExporter'
import { createInMemoryServerFactory } from '../mcp/inMemoryServers/builder'
import {
  createRouteDispatcher,
  dispatchDeepchatRoute,
  registerDeepchatRoutes,
  type RouteDispatcher
} from '@/routes'
import { createNodeScheduler } from '@/routes/scheduler'
import { coordinateApplicationDataReset } from './applicationDataReset'
import {
  AgentCliCommandAccess,
  AgentCliTokenAuthority,
  ArtifactSpool,
  CliAudioTranscriptionService,
  CliAuditLog,
  CliComputeService,
  CliLauncherService,
  CliMutationGuard,
  CliOcrService,
  CliRequestPolicy,
  CliRunService,
  CliServer,
  CliSkillService,
  createArtifactRoutes,
  createCliComputeRoutes,
  createCliMcpAdminRoutes,
  createCliProviderModelAdminRoutes,
  createCliRoutes,
  resolveBundledCliDirectory
} from '@/cli'
import { AcpRegistryMigrationService } from '@/agent/acp/catalog/acpRegistryMigrationService'
import { AcpAuthService } from '@/agent/acp/auth/acpAuthService'
import { createTerminalRoutes, resolveInteractiveShell, SessionTerminalService } from '@/terminal'
import { backgroundExecSessionManager } from '@/agent/shared/process/backgroundExecSessionManager'
import {
  runBuiltinMcpAllowlistCompatibilityMigration,
  runDisabledAgentToolCapabilityCleanupMigration,
  runHtmlRenderSessionToolsSeedMigration,
  runMainlineNormalizationMigration
} from './startupMigrations/sessionDataMigrations'
import { activateAppOnMac } from '@/lib/activateApp'
import { SessionRuntimeEvents } from '@/session/runtimeEvents'
import { TypedEventHub } from '@/events/typedEventHub'
import { SessionEventRouter } from '@/events/sessionEventRouter'
import { createMemoryProviderBindings } from './memoryProviderBindings'
import { createSessionPermissionPort } from './sessionPermissionAdapter'
import { MainShutdownCoordinator, type MainShutdownActionClaim } from './mainShutdownCoordinator'
import { DeferredServiceRunner } from './deferredServiceRunner'
import { elapsedMonotonicMs, readMonotonicNow } from '@/lib/monotonicTime'
import {
  EpisodeRegistry,
  TimeoutNotificationScheduler,
  systemNotificationClock
} from '@shared/notifications'

const CHATGPT_DEFAULT_MODELS_APPLIED_KEY = 'chatgptDefaultModelsApplied'

type ApplicationDatabaseMaintenancePort = SyncImportDatabasePort &
  DatabaseSecurityMigrationDatabasePort

export interface MainProcessControl {
  focusPrimaryWindow(): void
  handleDeepLink(url: string): Promise<void>
  clearPermissionCaches(): void
  confirmShutdown(): Promise<boolean>
  cancelShutdown(): void
  hasMainWindows(): boolean
  stop(reason: MainLogShutdownReason): Promise<MainShutdownActionClaim | undefined>
  stopForCleanup(): Promise<void>
}

function emitLiveDelegationObservation(observation: LiveDelegationLifecycleObservation): void {
  switch (observation.type) {
    case 'turn_queued':
      mainLogger.emit('orchestration.delegation.turn.queued', observation)
      break
    case 'child_bound':
      mainLogger.emit('orchestration.delegation.child.bound', observation)
      break
    case 'turn_started':
      mainLogger.emit('orchestration.delegation.turn.started', observation)
      break
    case 'turn_suspended':
      mainLogger.emit('orchestration.delegation.turn.suspended', observation)
      break
    case 'turn_resumed':
      mainLogger.emit('orchestration.delegation.turn.resumed', observation)
      break
    case 'turn_terminal':
      if (observation.status === 'failed') {
        mainLogger.emit('orchestration.delegation.turn.terminal', {
          parentSessionId: observation.parentSessionId,
          ...(observation.childSessionId ? { childSessionId: observation.childSessionId } : {}),
          delegationId: observation.delegationId,
          turnId: observation.turnId,
          status: observation.status,
          ...(observation.durationMs === undefined ? {} : { durationMs: observation.durationMs }),
          error: { category: observation.errorCategory }
        })
      } else {
        mainLogger.emit('orchestration.delegation.turn.terminal', {
          parentSessionId: observation.parentSessionId,
          ...(observation.childSessionId ? { childSessionId: observation.childSessionId } : {}),
          delegationId: observation.delegationId,
          turnId: observation.turnId,
          status: observation.status,
          ...(observation.durationMs === undefined ? {} : { durationMs: observation.durationMs })
        })
      }
      break
    case 'reconciliation_terminal':
      if (observation.outcome === 'failed' || observation.outcome === 'quarantined') {
        mainLogger.emit('orchestration.delegation.reconciliation.terminal', {
          parentSessionId: observation.parentSessionId,
          ...(observation.childSessionId ? { childSessionId: observation.childSessionId } : {}),
          delegationId: observation.delegationId,
          turnId: observation.turnId,
          outcome: observation.outcome,
          error: { category: observation.errorCategory }
        })
      } else {
        mainLogger.emit('orchestration.delegation.reconciliation.terminal', {
          parentSessionId: observation.parentSessionId,
          ...(observation.childSessionId ? { childSessionId: observation.childSessionId } : {}),
          delegationId: observation.delegationId,
          turnId: observation.turnId,
          outcome: observation.outcome
        })
      }
      break
    case 'stale_result_rejected':
      mainLogger.emit('orchestration.delegation.stale_result.rejected', observation)
      break
    case 'observations_dropped':
      mainLogger.emit('orchestration.delegation.observations.dropped', observation)
      break
  }
}

function createLivePort<T extends object>(resolve: () => T): T {
  return new Proxy({} as T, {
    get(_target, property) {
      const target = resolve()
      const value = Reflect.get(target, property, target)
      return typeof value === 'function' ? value.bind(target) : value
    }
  })
}

export async function createMainProcessControl(dependencies: {
  previousAppVersion?: string
  settingsStore: SettingsStore
  secretStore: SecretStore
  privacySettings: PrivacySettings
  proxySettings: ProxySettings
  mcpSettings: McpSettings
  mcpAppSandboxRegistry: McpAppSandboxRegistry
  acpCatalogSettings: AcpCatalogSettings
  database: MainDatabase
  settingsDatabase: SettingsDatabase
  providerDatabase: ProviderDatabase
  agentDatabase: AgentDatabase
  databaseSecurityService: DatabaseSecurityService
  startupWorkloadCoordinator: StartupWorkloadCoordinator
  startupRunId: string
  requestUpdateInstall: (installAction: () => void) => Promise<void>
  onWindowCreated: (isMainWindow: boolean) => void
  splash: import('./splashWindow').SplashWindow
  bindControl: (control: MainProcessControl) => void
}) {
  const databaseSecurityService = dependencies.databaseSecurityService
  const startupWorkloadCoordinator = dependencies.startupWorkloadCoordinator
  const deferredServiceRunner = new DeferredServiceRunner()
  const mainDatabase = dependencies.database
  const fileWatcherService = new FileWatcherService()
  let windowPresenter: IWindowPresenter
  let providerSettings: ProviderSettings
  let acpProviderAdminPort: AcpProviderAdminPort
  let exporter: IConversationExporter
  let deviceService: DeviceService
  let upgradeService: UpgradeService
  let shortcutPresenter: IShortcutPresenter
  let fileService: FileServicePort
  let ocrRuntimeService: OcrRuntimeService
  let ocrSettings: OcrSettings
  let mcpService: McpService
  let syncService: SyncService
  let syncPeerService: SyncPeerService
  let syncHostService: SyncHostService
  let syncReplica: SyncReplicaStore | undefined
  let automaticSync: AutomaticSync | undefined
  const syncActiveSessions = new SyncSessionActivity(() => syncReplica?.wake())
  let deeplinkService: DeeplinkService
  let notificationService: NotificationService
  let tabPresenter: TabPresenter
  let trayPresenter: TrayPresenter
  let oauthService: OAuthService
  let floatingButtonPresenter: FloatingButtonPresenter
  let knowledgeService: KnowledgeServicePort
  let workspaceService: WorkspaceServicePort
  let toolService: ToolService
  let dimAgent: ReturnType<typeof createDimAgent>
  let dimMemory: ReturnType<typeof createDimMemoryRuntime>
  let dimTools: DimProductTools
  let dimInspector: DimTimelineInspector
  let dimContext: DimProductContext
  let yoBrowserPresenter: IYoBrowserPresenter
  let computerUsePreviewPresenter: ComputerUsePreviewPresenter
  let agentPreviewCoordinator: AgentPreviewCoordinator
  let dialogService: DialogServicePort
  let skillService: SkillServicePort & SkillMetadataSnapshotPort
  let skillSyncService: SkillSyncServicePort
  let sessionQuery: SessionQuery
  let desktopSessionBinding: DesktopSessionBinding
  let sessionAssignmentPolicy: SessionAssignmentPolicy
  let sessionAssignment: SessionAssignment
  let sessionTurn: SessionTurn
  let sessionLifecycle: SessionLifecycle
  let sessionDeletion: SessionDeletion
  let sessionPermissionPort: SessionPermissionPort
  let agentManager: AgentManager
  let acpAgentRuntime: AcpAgentRuntime
  let memoryService: MemoryServicePort
  let projectService: ProjectService
  let remoteService: RemoteServiceLike
  let pluginService: PluginServicePort
  let freefallPermissionGuideWindow: FreefallPermissionGuideWindow | null = null
  let hookService: HookService
  let cronJobs: SchedulerService
  let commandPermissionService: CommandPermissionService
  let filePermissionService: FilePermissionService
  let settingsPermissionService: SettingsPermissionService
  let approvalBroker: ApprovalBroker
  let toolPermissionBroker: ToolPermissionBroker
  let legacyChatImportService: LegacyChatImportService
  let usageStatsService: UsageStatsService
  let appSessionService: AppSessionService
  let sessionDataMigrationSQLite: SessionDataMigrationSQLitePort
  let sessionHistorySearch: SessionHistorySearch
  let agentSessionExportService: AgentSessionExportService
  let sessionTranslation: SessionTranslation
  let liveDelegationService: LiveDelegationService
  let acpAsLlmProviderSessionControl: AcpAsLlmProviderSessionControlPort
  let routeDispatcher: RouteDispatcher | undefined
  let cliComputeService: CliComputeService
  let cliAudioTranscriptionService: CliAudioTranscriptionService
  let cliOcrService: CliOcrService
  let cliSkillService: CliSkillService
  let cliMutationGuard: CliMutationGuard
  let cliRequestPolicy: CliRequestPolicy
  let cliRunService: CliRunService
  let hasInitialized = false
  let databaseMaintenanceState: 'running' | 'maintenance' | 'failed' = 'running'
  let appLifecycleState: 'starting' | 'running' | 'stopping' | 'stopped' = 'starting'
  let shutdownStepFailures = 0
  let pluginInitializationPromise: Promise<void> | null = null
  let skillInitializationPromise: Promise<void> | null = null
  let skillSyncScanPromise: Promise<void> | null = null

  windowPresenter = new WindowPresenter(
    {
      getCloseToQuit: () => dependencies.settingsStore.get<boolean>('closeToQuit') ?? false,
      getContentProtectionEnabled: () =>
        dependencies.settingsStore.get<boolean>('contentProtectionEnabled') ?? false
    },
    () => {
      restartApplication().catch((error) => logger.error('Application restart failed:', error))
    },
    dependencies.onWindowCreated,
    startupWorkloadCoordinator
  )
  let resolveSessionRunId = (_sessionId: string): string | null | undefined => null
  let resolveBoundRendererIds = (_sessionId: string): readonly number[] => []
  const typedEventHub = new TypedEventHub({
    renderer: {
      broadcast: (envelope) => windowPresenter.sendToAllWindows(DEEPCHAT_EVENT_CHANNEL, envelope),
      send: (webContentsId, envelope) =>
        (windowPresenter as WindowPresenter).sendToWebContents(
          webContentsId,
          DEEPCHAT_EVENT_CHANNEL,
          envelope
        )
    },
    log: logger
  })
  const sessionEventRouter = new SessionEventRouter({
    hub: typedEventHub,
    resolveSessionRunId: (sessionId) => resolveSessionRunId(sessionId),
    getBoundRendererIds: (sessionId) => resolveBoundRendererIds(sessionId)
  })
  const agentCliTokenAuthority = new AgentCliTokenAuthority()
  const artifactSpool = new ArtifactSpool({
    directory: path.join(app.getPath('userData'), 'local-control', 'artifacts'),
    consumeAgentBytes: (tokenId, bytes) => agentCliTokenAuthority.consumeBytes(tokenId, bytes),
    log: logger
  })
  const cliAuditLog = new CliAuditLog({
    directory: path.join(app.getPath('userData'), 'local-control')
  })
  const cliServer = new CliServer({
    userDataPath: app.getPath('userData'),
    appVersion: app.getVersion(),
    dispatch: async (method, input, caller, signal) => {
      if (cliAudioTranscriptionService?.handlesRpc(method)) {
        assertRouteAllowedDuringDatabaseMaintenance(method)
        return await cliAudioTranscriptionService.dispatchRpc(method, input, caller, signal)
      }
      if (cliOcrService?.handlesRpc(method)) {
        assertRouteAllowedDuringDatabaseMaintenance(method)
        return await cliOcrService.dispatchRpc(method, input, caller, signal)
      }
      if (!routeDispatcher) throw new Error('CLI route dispatcher is not ready')
      signal.throwIfAborted()
      const output = await dispatchDeepchatRoute(routeDispatcher, method, input, { caller })
      signal.throwIfAborted()
      return output
    },
    dispatchStream: async (method, input, caller, requestId, signal, emit) => {
      if (cliRunService?.handlesStream(method)) {
        assertRouteAllowedDuringDatabaseMaintenance(method)
        return await cliRunService.dispatchStream(method, input, caller, signal, emit)
      }
      if (!cliComputeService) throw new Error('CLI compute service is not ready')
      assertRouteAllowedDuringDatabaseMaintenance(method)
      return await cliComputeService.dispatchStream(method, input, caller, requestId, signal, emit)
    },
    dispatchUpload: async (method, input, upload, caller, signal) => {
      assertRouteAllowedDuringDatabaseMaintenance(method)
      if (cliAudioTranscriptionService?.handlesUpload(method)) {
        return await cliAudioTranscriptionService.dispatchUpload(
          method,
          input,
          upload,
          caller,
          signal
        )
      }
      if (cliOcrService?.handlesUpload(method)) {
        return await cliOcrService.dispatchUpload(method, input, upload, caller, signal)
      }
      if (cliSkillService?.handlesUpload(method)) {
        return await cliSkillService.dispatchUpload(method, input, upload, caller, signal)
      }
      throw new Error(`CLI upload service is not ready for ${method}`)
    },
    authorize: async (input) => {
      if (!cliRequestPolicy) throw new Error('CLI request policy is not ready')
      return await cliRequestPolicy.authorize(input)
    },
    beginAgentRequest: (token) => agentCliTokenAuthority.beginRequest(token),
    artifactSpool,
    log: logger
  })
  const semanticNotificationScheduler = new TimeoutNotificationScheduler()
  const semanticNotificationEpisodes = new EpisodeRegistry(
    systemNotificationClock,
    semanticNotificationScheduler
  )
  let handleSemanticRendererUnavailable = (_webContentsId: number): void => undefined
  let handleApprovalRendererUnavailable = (_webContentsId: number): void => undefined
  const semanticNotificationTargets = new ElectronWindowNotificationTargets(
    windowPresenter,
    () => tabPresenter,
    (webContentsId) => {
      handleSemanticRendererUnavailable(webContentsId)
      handleApprovalRendererUnavailable(webContentsId)
    }
  )
  const semanticNotificationDiagnostics = new AggregatedWindowNotificationDiagnostics({
    scheduler: semanticNotificationScheduler,
    write: (event) => logger.warn('[NotificationRouter] delivery diagnostic', event)
  })
  const semanticNotificationRouter = new WindowNotificationRouter({
    clock: systemNotificationClock,
    scheduler: semanticNotificationScheduler,
    episodes: semanticNotificationEpisodes,
    targets: semanticNotificationTargets,
    diagnostics: semanticNotificationDiagnostics
  })
  handleSemanticRendererUnavailable = (webContentsId) => {
    void semanticNotificationRouter
      .availabilityChanged({ unavailableWebContentsIds: [webContentsId] })
      .catch((error) => {
        logger.warn('[NotificationRouter] renderer invalidation failed', error)
      })
  }
  const semanticNotifications: SemanticNotificationPublisher = {
    occur: (intent) => {
      void semanticNotificationRouter.occur(intent).catch((error) => {
        logger.warn('[NotificationRouter] occurrence failed', error)
      })
    },
    recover: (intent) => {
      void semanticNotificationRouter.recover(intent).catch((error) => {
        logger.warn('[NotificationRouter] recovery failed', error)
      })
    }
  }
  const publishDeepchatEvent = (name: DeepchatEventName, payload: unknown): void => {
    sessionEventRouter.publish(name, payload)
    if (name === 'sessions.status.changed') {
      const state = payload as { sessionId: string; status: string }
      syncActiveSessions.update(state.sessionId, state.status)
    }
  }
  dependencies.mcpAppSandboxRegistry.setConsentPublisher((windowId, payload) => {
    windowPresenter.sendToWindow(
      windowId,
      DEEPCHAT_EVENT_CHANNEL,
      createDeepchatEventEnvelope('mcp.app.consent.request', payload)
    )
  })
  const unsubscribeStartupWorkload = startupWorkloadCoordinator.subscribe((payload) => {
    publishDeepchatEvent('startup.workload.changed', payload)
  })
  providerSettings = new ProviderSettings(
    dependencies.settingsStore,
    dependencies.privacySettings,
    dependencies.providerDatabase,
    publishDeepchatEvent,
    dependencies.previousAppVersion
  )

  const memoryDatabase = new MemoryDatabase(mainDatabase)
  const sessionData = createSessionData(
    mainDatabase,
    () => memoryDatabase.ingestionProjectionTable,
    {
      publishPendingInputsChanged: (sessionId) =>
        publishDeepchatEvent('sessions.pendingInputs.changed', {
          sessionId,
          version: Date.now()
        }),
      publishMessagesChanged: (sessionId, messages) =>
        publishDeepchatEvent('sessions.messages.changed', {
          sessionId,
          messages,
          version: Date.now()
        })
    }
  )
  const tapeInspectorHeadWatcher = new TapeInspectorHeadWatcher({
    readHead: (sessionId) =>
      dimInspector?.getHead(sessionId) ?? sessionData.tapeStore.getTapeInspectorHead(sessionId),
    emit: (webContentsId, pulse) => {
      typedEventHub.publish(sessionsTapeInspectorHeadChangedEvent.name, pulse, {
        kind: 'renderer',
        webContentsId
      })
    },
    watchRendererDestroyed: (webContentsId, listener) => {
      const target = electronWebContents.fromId(webContentsId)
      if (!target || target.isDestroyed()) {
        queueMicrotask(listener)
        return () => {}
      }
      target.once('destroyed', listener)
      return () => target.removeListener('destroyed', listener)
    },
    onError: (error, sessionId) => {
      logger.warn('[TapeInspectorHeadWatcher] Failed to read committed head', {
        sessionId,
        error
      })
    }
  })
  const taskContractService = new TaskContractService(
    () => sessionData.database.deepchatContractStore
  )
  const taskEvaluationService = new TaskEvaluationService(
    () => sessionData.database.deepchatContractStore
  )
  const liveDelegationRepository = new LiveDelegationRepository(
    new LiveDelegationDatabase(mainDatabase),
    taskContractService,
    taskEvaluationService
  )
  const sessionRuntimeEvents = new SessionRuntimeEvents()
  const projectDatabase = new ProjectDatabase(mainDatabase)
  const agentDatabase = dependencies.agentDatabase
  const settingsDatabase = dependencies.settingsDatabase
  const providerDatabase = dependencies.providerDatabase
  const schedulerDatabase = new SchedulerDatabase(mainDatabase)
  const appDatabase = new AppDatabase(mainDatabase)
  const agentRepository = new AgentRepository(agentDatabase, sessionData.database, memoryDatabase)
  const agentLifecycle = new AgentLifecycleGate()
  const sessionDeletionGate = new SessionDeletionGate()
  const promptSettings = new PromptSettings(dependencies.settingsStore, {
    publishCustomPromptsChanged: (prompts) =>
      publishDeepchatEvent('config.customPrompts.changed', {
        prompts,
        version: Date.now()
      }),
    publishSystemPromptsChanged: (state) =>
      publishDeepchatEvent('config.systemPrompts.changed', {
        ...state,
        version: Date.now()
      })
  })
  appSessionService = new AppSessionService(projectDatabase, sessionData.database, () =>
    projectService.notifyEnvironmentProjectionChanged()
  )
  resolveSessionRunId = (sessionId) => {
    const visited = new Set<string>()
    let currentSessionId: string | null = sessionId
    while (currentSessionId && visited.size < 32 && !visited.has(currentSessionId)) {
      visited.add(currentSessionId)
      const session = appSessionService.get(currentSessionId)
      if (!session) return undefined
      if (session.metadata?.source === 'cli_run') return session.id
      currentSessionId = session.parentSessionId ?? null
    }
    return currentSessionId ? undefined : null
  }
  sessionDataMigrationSQLite = {
    get appSettingsTable() {
      return settingsDatabase.appSettingsTable
    },
    getDatabase: () => sessionData.database.getDatabase(),
    get newSessionsTable() {
      return sessionData.database.newSessionsTable
    },
    get newSessionActiveSkillsTable() {
      return sessionData.database.newSessionActiveSkillsTable
    },
    get newSessionDisabledAgentToolsTable() {
      return sessionData.database.newSessionDisabledAgentToolsTable
    },
    get deepchatSearchDocumentsTable() {
      return sessionData.database.deepchatSearchDocumentsTable
    },
    get deepchatUserMessagesTable() {
      return sessionData.database.deepchatUserMessagesTable
    },
    get deepchatUserMessageFilesTable() {
      return sessionData.database.deepchatUserMessageFilesTable
    },
    get deepchatUserMessageLinksTable() {
      return sessionData.database.deepchatUserMessageLinksTable
    },
    get deepchatAssistantBlocksTable() {
      return sessionData.database.deepchatAssistantBlocksTable
    }
  }
  legacyChatImportService = new LegacyChatImportService(
    appDatabase,
    sessionData.database,
    projectDatabase,
    memoryDatabase,
    sessionData.tapeStore,
    undefined,
    () => projectService.notifyEnvironmentProjectionChanged()
  )
  usageStatsService = new UsageStatsService(
    sessionData.database,
    providerSettings,
    dependencies.settingsStore,
    sessionData.tapeStore
  )
  const desktopSettings = new DesktopSettings(
    dependencies.settingsStore,
    {
      refreshLanguage: () => {
        floatingButtonPresenter.refreshLanguage()
        freefallPermissionGuideWindow?.refreshLanguage()
        void tabPresenter.refreshLanguage()
      },
      refreshTheme: () => {
        freefallPermissionGuideWindow?.refreshTheme()
        return floatingButtonPresenter.refreshTheme()
      }
    },
    publishDeepchatEvent
  )
  const fontSettings = new FontSettings(dependencies.settingsStore, publishDeepchatEvent)
  const skillSettings = new SkillSettings(dependencies.settingsStore)
  const traceSettings = new AgentTraceSettings(dependencies.settingsStore)

  const acpSessionPersistence = new AcpSessionPersistence(
    agentDatabase,
    sessionData.database,
    projectDatabase,
    () => projectService.notifyEnvironmentProjectionChanged()
  )
  let providerRuntime!: ProviderRuntime
  oauthService = new OAuthService(
    {
      getProviderById: (providerId) => providerSettings.getProviderById(providerId),
      setProviderById: (providerId, provider) =>
        providerRuntime.setProviderById(providerId, provider)
    },
    publishDeepchatEvent,
    {
      codexRetiredNotice: {
        pending: () =>
          dependencies.settingsStore.get<boolean>(CODEX_RETIRED_NOTICE_PENDING_KEY) === true,
        dismiss: () => dependencies.settingsStore.set(CODEX_RETIRED_NOTICE_PENDING_KEY, false)
      },
      onAccountChanged: (signedIn, accountKey) => {
        const provider = providerSettings.getProviderById(CHATGPT_PROVIDER_ID)
        if (!provider) return
        if (!signedIn) {
          providerRuntime.supersedeProviderCatalogRefresh(CHATGPT_PROVIDER_ID)
          providerRuntime.replaceProviderCatalogFromSource(CHATGPT_PROVIDER_ID, [], 'config')
          return
        }
        if (!provider.enable) {
          providerRuntime.updateProviderAtomic(CHATGPT_PROVIDER_ID, { enable: true })
        }
        void providerRuntime
          .refreshProviderCatalog(CHATGPT_PROVIDER_ID, 'config')
          .then(async () => {
            const account = accountKey ?? ''
            const applied = dependencies.settingsStore.get<unknown>(
              CHATGPT_DEFAULT_MODELS_APPLIED_KEY
            )
            const appliedAccounts = Array.isArray(applied)
              ? applied.filter((entry): entry is string => typeof entry === 'string')
              : []
            if (appliedAccounts.includes(account) || (applied === true && !account)) return
            const models = providerSettings.getProviderModels(CHATGPT_PROVIDER_ID)
            if (models.length === 0) return
            const statuses = providerSettings.getBatchModelStatus(
              CHATGPT_PROVIDER_ID,
              models.map((model) => model.id)
            )
            if (!Object.values(statuses).some(Boolean)) {
              providerSettings.batchSetModelStatus(
                CHATGPT_PROVIDER_ID,
                Object.fromEntries(models.slice(0, 3).map((model) => [model.id, true]))
              )
            }
            dependencies.settingsStore.set(CHATGPT_DEFAULT_MODELS_APPLIED_KEY, [
              ...appliedAccounts,
              account
            ])
          })
          .catch((error) => {
            logger.warn('[ChatGPT] Model refresh after sign-in failed:', error)
          })
      }
    }
  )
  const agentSettings = new AgentSettings(
    dependencies.settingsStore,
    agentRepository,
    dependencies.acpCatalogSettings,
    () => dependencies.privacySettings.isEnabled(),
    app.getPath('userData'),
    {
      getModelConfig: (modelId, providerId) => providerSettings.getModelConfig(modelId, providerId),
      setAcpProviderEnabled: (enabled) => {
        const provider = providerSettings.getProviderById('acp')
        if (provider && provider.enable !== enabled) {
          providerRuntime.updateProviderAtomic('acp', { enable: enabled })
        }
      },
      clearAcpProviderModels: () =>
        providerRuntime.replaceProviderCatalogFromSource('acp', [], 'acp'),
      clearAcpProviderModelStatus: () => providerSettings.clearProviderModelStatusCache('acp'),
      refreshAcpProviderAgents: async (agentIds) => {
        const provider = providerRuntime.getProviderInstance('acp')
        if (!(provider instanceof AcpProvider)) {
          throw new Error('ACP provider is not initialized.')
        }
        await provider.refreshAgents(agentIds)
      }
    },
    {
      publishCatalogChanged: (agentIds) =>
        emitAgentCatalogChanged(agentSettings, publishDeepchatEvent, agentIds),
      publishAcpModelsChanged: () => {
        emitModelsChanged(publishDeepchatEvent, 'acp')
        emitAcpAgentModelsChanged(publishDeepchatEvent)
      },
      publishSessionsUpdated: () =>
        publishDeepchatEvent('sessions.updated', {
          sessionIds: [],
          reason: 'list-refreshed'
        })
    },
    (agentId) => memoryService.cleanupDeletedAgentResources(agentId),
    async (agentId) => {
      await ensureSkillServicesInitialized()
      await skillService.cleanupAgentSkills(agentId)
    },
    (agentId) => memoryService.onAgentMemoryMaintenanceConfigChanged(agentId),
    skillSettings,
    agentLifecycle
  )
  const acpRuntimeOwner = createAcpRuntimeOwner({
    providerConfig: providerSettings,
    agentSettings,
    mcpSettings: dependencies.mcpSettings,
    sessionPersistence: acpSessionPersistence,
    titles: {
      get: (sessionId) => appSessionService.get(sessionId)?.title,
      apply: (sessionId, expected, title) => {
        const session = appSessionService.get(sessionId)
        if (!session || session.title !== expected) return false
        appSessionService.update(sessionId, { title })
        publishDeepchatEvent('sessions.updated', { sessionIds: [sessionId], reason: 'updated' })
        return true
      }
    },
    publishEvent: publishDeepchatEvent,
    registry: {
      getNpmRegistry: () => mcpService.getNpmRegistry(),
      getUvRegistry: () => mcpService.getUvRegistry()
    }
  })
  const acpAuthService = new AcpAuthService({
    owner: acpRuntimeOwner,
    agentSettings,
    sendToRenderer: (webContentsId, name, payload) => {
      const target = electronWebContents.fromId(webContentsId)
      if (!target || target.isDestroyed()) return
      target.send(DEEPCHAT_EVENT_CHANNEL, createDeepchatEventEnvelope(name, payload))
    },
    onRendererDestroyed: (webContentsId, callback) => {
      const target = electronWebContents.fromId(webContentsId)
      if (!target || target.isDestroyed()) {
        queueMicrotask(callback)
        return () => {}
      }
      target.once('destroyed', callback)
      return () => target.removeListener('destroyed', callback)
    }
  })
  const sessionTerminalService = new SessionTerminalService({
    resolveWorkdir: (sessionId, ownerWebContentsId, draftWorkdir) => {
      const session = appSessionService.get(sessionId)
      if (!session) return null
      if (
        draftWorkdir &&
        session.isDraft &&
        sessionLifecycle.ownsDraftSession(sessionId, ownerWebContentsId)
      ) {
        return path.isAbsolute(draftWorkdir) ? draftWorkdir : null
      }
      return session.projectDir ?? null
    },
    resolveShell: () => resolveInteractiveShell(),
    resolveEnvironment: async () => ({
      ...Object.fromEntries(
        Object.entries(process.env).filter(
          (entry): entry is [string, string] => typeof entry[1] === 'string'
        )
      ),
      ...(await getShellEnvironment())
    }),
    sendOutput: (webContentsId, terminalId, offset, data) => {
      const target = electronWebContents.fromId(webContentsId)
      if (!target || target.isDestroyed()) return
      target.send(
        DEEPCHAT_EVENT_CHANNEL,
        createDeepchatEventEnvelope('terminal.output', { terminalId, offset, data })
      )
    },
    sendExit: (webContentsId, terminalId, exitCode, signal) => {
      const target = electronWebContents.fromId(webContentsId)
      if (!target || target.isDestroyed()) return
      target.send(
        DEEPCHAT_EVENT_CHANNEL,
        createDeepchatEventEnvelope('terminal.exit', {
          terminalId,
          exitCode,
          ...(signal ? { signal } : {})
        })
      )
    },
    onRendererDestroyed: (webContentsId, callback) => {
      const target = electronWebContents.fromId(webContentsId)
      if (!target || target.isDestroyed()) {
        queueMicrotask(callback)
        return () => {}
      }
      target.once('destroyed', callback)
      return () => target.removeListener('destroyed', callback)
    }
  })
  const dimGateway = new DimProductGateway({
    resolve: (id) => dimTools.resolve(id),
    pluginHooks: async (request, signal) => {
      const scope = await dimScopes.owner(request.sessionId, signal)
      authorizeDimScope(scope.binding)
      const sources = (await pluginService.contextHooks?.nativeSources(signal)) ?? []
      scope.assertCurrent()
      authorizeDimScope(scope.binding)
      return sources
        .map((source) => ({
          ...source,
          hooks: source.hooks.filter(
            (hook) =>
              hook.event === request.event &&
              (request.includeUnmatched ||
                !hook.matcher ||
                new RegExp(hook.matcher).test(request.matcher))
          )
        }))
        .filter((source) => source.hooks.length > 0)
    },
    context: (request, signal) => dimContext.prepare(request, signal),
    mediaInput: async (request, signal) => {
      const scope = await dimScopes.owner(request.sessionId, signal)
      authorizeDimScope(scope.binding)
      const input = await dimScopes.mediaInput(request, signal)
      scope.assertCurrent()
      authorizeDimScope(scope.binding)
      return input
    },
    titleModel: async (id, signal) => {
      const scope = dimScopes.bound(id, signal)
      if (!scope) return null
      authorizeDimScope(scope.binding)
      const session = appSessionService.get(scope.binding.sessionId)
      if (!session) throw new Error('Title model has no desktop owner')
      const preference = (await agentSettings.resolveDeepChatAgentConfig(session.agentId))
        .assistantModel
      scope.assertCurrent()
      if (!preference?.providerId || !preference.modelId) return null
      const model = await dimModels.admit(preference.providerId, preference.modelId)
      scope.assertCurrent()
      authorizeDimScope(scope.binding)
      const current = (await agentSettings.resolveDeepChatAgentConfig(session.agentId))
        .assistantModel
      scope.assertCurrent()
      if (current?.providerId !== preference.providerId || current.modelId !== preference.modelId)
        throw new Error('Title model preference changed during admission')
      return model
    },
    mcp: async (id, signal) => {
      const scope = await dimScopes.owner(id, signal)
      authorizeDimScope(scope.binding)
      scope.assertCurrent()
      const configuration = await dimMcpConfiguration(scope.binding.sessionId)
      scope.assertCurrent()
      authorizeDimScope(scope.binding)
      scope.assertCurrent()
      return configuration.servers
    },
    toolReview: createDimToolReview({
      reviewer: {
        providerSettings,
        agentSettings,
        providerRuntime: {
          executeWithRateLimit: (...args) => providerRuntime.executeWithRateLimit(...args),
          generateCompletionStandalone: (...args) =>
            providerRuntime.generateCompletionStandalone(...args),
          runJudgment: (...args) => providerRuntime.runJudgment(...args)
        },
        getSessionAgentId: (sessionId) => appSessionService.get(sessionId)?.agentId
      },
      owner: async (id, signal) => {
        const scope = await dimScopes.owner(id, signal)
        authorizeDimScope(scope.binding)
        scope.assertCurrent()
        return {
          sessionId: scope.binding.sessionId,
          providerId: scope.description.model.providerId,
          modelId: scope.description.model.modelId,
          assertCurrent: () => {
            scope.assertCurrent()
            authorizeDimScope(scope.binding)
          }
        }
      },
      messages: (sessionId) => sessionData.transcript.getMessages(sessionId),
      catalog: (nativeId) => dimTools.resolve(nativeId)
    }),
    credential: (id, reference, signal) => dimModels.credential(id, reference, signal),
    connectionAuth: (id, modelId, rejectedLease, signal) =>
      dimModels.connectionAuth(id, modelId, rejectedLease, signal)
  })
  const nativeRuntimeRoot = app.isPackaged
    ? path.join(process.resourcesPath, 'app.asar.unpacked', 'runtime')
    : path.join(app.getAppPath(), 'runtime')
  const dimHost = new DimRuntimeSupervisor({
    runtimeRoot: path.join(nativeRuntimeRoot, 'dim'),
    profileRoot: app.getPath('userData'),
    nodeExecutable: path.join(
      nativeRuntimeRoot,
      'node',
      ...(process.platform === 'win32' ? ['node.exe'] : ['bin', 'node'])
    ),
    nativePlugins: true,
    contextBridge: true,
    gateway: dimGateway,
    diagnostic: createDimRuntimeDiagnostic(logger)
  })
  const dimModelBridge = new DimModelBridge(dimHost)
  const dimCredentials = new DimProviderCredentials()
  registerNativeMediaCache(new DimModality(dimHost), new DimMediaFiles(dimHost))
  const dimModels = new DimModelCatalog({
    settings: providerSettings,
    models: dimModelBridge,
    grants: sessionData.database.dimProviderGrantsTable,
    credential: (provider, signal) => dimCredentials.resolve(provider, signal),
    connectionAuth: (provider, rejectedLease, signal) =>
      dimCredentials.connectionAuth(provider, rejectedLease, signal)
  })
  const dimAuxiliary = new DimAuxiliaryModels({
    models: dimModels,
    bridge: dimModelBridge,
    parameters: (providerId, modelId) => {
      const config = providerSettings.getModelConfig(modelId, providerId)
      return dimModels.parameters(providerId, modelId, {
        ...config,
        temperature: config.temperature ?? 0.7
      })
    }
  })
  providerRuntime = new ProviderRuntime(
    providerSettings,
    desktopSettings,
    agentSettings,
    dependencies.mcpSettings,
    acpRuntimeOwner,
    acpSessionPersistence,
    publishDeepchatEvent
  )
  providerRuntime.setNativeModels(dimAuxiliary)
  providerRuntime.setNativeDecisions(
    new DimDecisions({ models: dimModels, bridge: dimModelBridge })
  )
  providerRuntime.setNativeEmbedding(
    new DimEmbeddingModels({ models: dimModels, bridge: dimModelBridge })
  )
  providerRuntime.setNativeMedia(
    new DimMediaModels({
      settings: providerSettings,
      models: dimModels,
      media: new DimModality(dimHost)
    })
  )
  cliComputeService = new CliComputeService({
    providerSettings,
    providerRuntime,
    artifactSpool,
    mediaCacheDirectory: path.join(app.getPath('userData'), 'images'),
    log: logger
  })
  cliAudioTranscriptionService = new CliAudioTranscriptionService({
    providerSettings,
    providerRuntime,
    artifactSpool,
    log: logger
  })
  const agentDefaults = new DeepChatDefaults({
    settings: dependencies.settingsStore,
    publishSettingChanged: (key, value) =>
      publishDeepchatEvent('settings.changed', {
        changedKeys: [key],
        version: Date.now(),
        values: { [key]: value }
      })
  })
  const commandShellService = new CommandShellService({
    settings: dependencies.settingsStore,
    windowsShell: createDimShellSettings(dimHost, app.getPath('userData'))
  })
  const unsubscribeProviderDbCatalog = providerDbLoader.subscribeCatalogChanges((change) => {
    if (change.reason === 'updated') {
      providerRuntime.handleProviderDbUpdated()
    }
  })
  acpProviderAdminPort = providerRuntime
  acpAsLlmProviderSessionControl = providerRuntime
  const commandPermissionHandler = new CommandPermissionService()
  const resolveCliDirectory = () =>
    resolveBundledCliDirectory({
      appPath: app.getAppPath(),
      resourcesPath: process.resourcesPath,
      isPackaged: app.isPackaged
    })
  const cliLauncherService = new CliLauncherService({
    homeDirectory: app.getPath('home'),
    userDataDirectory: app.getPath('userData'),
    environmentPath: process.env.PATH,
    shell: process.env.SHELL,
    localAppDataDirectory: process.env.LOCALAPPDATA,
    resolveCliDirectory
  })
  const agentCliCommandAccess = new AgentCliCommandAccess({
    tokenAuthority: agentCliTokenAuthority,
    commandPermission: commandPermissionHandler,
    resolveCliDirectory
  })
  commandPermissionService = commandPermissionHandler
  filePermissionService = new FilePermissionService()
  settingsPermissionService = new SettingsPermissionService()
  approvalBroker = new ApprovalBroker({ log: logger })
  toolPermissionBroker = new ToolPermissionBroker({ approvalBroker })
  cliMutationGuard = new CliMutationGuard(approvalBroker, {
    getTarget: async () => {
      const focused = await semanticNotificationTargets.getFocusedTarget()
      const target =
        focused?.kind === 'main'
          ? focused
          : (await semanticNotificationTargets.getExistingTargets()).find(
              (candidate) => candidate.kind === 'main'
            )
      return target ? { windowId: target.windowId, webContentsId: target.webContentsId } : null
    },
    present: async (target, payload) => {
      const readyTarget = await semanticNotificationTargets.getTargetForWindow(target.windowId)
      if (
        !readyTarget ||
        readyTarget.kind !== 'main' ||
        readyTarget.webContentsId !== target.webContentsId
      ) {
        return false
      }
      windowPresenter.show(target.windowId, true)
      return await semanticNotificationTargets.sendDeepchatEvent(
        readyTarget,
        approvalRequestedEvent.name,
        payload
      )
    },
    close: async (target, payload) => {
      const readyTarget = await semanticNotificationTargets.getTargetByWebContents(
        target.webContentsId
      )
      if (!readyTarget || readyTarget.kind !== 'main' || readyTarget.windowId !== target.windowId) {
        return
      }
      await semanticNotificationTargets.sendDeepchatEvent(
        readyTarget,
        approvalClosedEvent.name,
        payload
      )
    }
  })
  handleApprovalRendererUnavailable = (webContentsId) => {
    cliMutationGuard.cancelRenderer(webContentsId)
  }
  cliRequestPolicy = new CliRequestPolicy({
    mutationGuard: cliMutationGuard,
    audit: (record) => cliAuditLog.record(record)
  })
  const liveDelegationConsent = new LiveDelegationConsentAuthority()
  deviceService = new DeviceService()
  const loggingService = new LoggingService(
    dependencies.settingsStore,
    () => {
      restartApplication().catch((error) => logger.error('Application restart failed:', error))
    },
    publishDeepchatEvent,
    setMainLoggingEnabled
  )
  const rendererPerformanceLogService = new RendererPerformanceLogService(
    dependencies.settingsStore
  )
  projectService = new ProjectService(
    projectDatabase,
    sessionData.database,
    deviceService,
    dependencies.settingsStore,
    (projectPath, version) =>
      publishDeepchatEvent('config.defaultProjectPath.changed', {
        path: projectPath,
        version
      }),
    (action, environmentPath, version) =>
      publishDeepchatEvent(projectEnvironmentsChangedEvent.name, {
        action,
        path: environmentPath,
        version
      })
  )
  const nowledgeMemConnections = new NowledgeMemConnections(
    dependencies.settingsStore,
    dependencies.secretStore,
    dependencies.mcpSettings
  )
  dependencies.mcpSettings.setPluginBindingResolver(NOWLEDGE_PLUGIN_ID, (config) =>
    nowledgeMemConnections.getMcpBindings(config)
  )
  exporter = new ConversationExporterService({
    nowledgeMemConnections,
    sqlitePresenter: sessionData.database,
    settings: dependencies.settingsStore
  })
  const updateSettings = new UpdateSettings(dependencies.settingsStore)
  upgradeService = new UpgradeService(
    updateSettings,
    () => dependencies.privacySettings.isEnabled(),
    dependencies.requestUpdateInstall,
    publishDeepchatEvent,
    (observation) =>
      mainLogger.emit('app.update.operation.failed', {
        operation: observation.operation,
        error: { category: observation.errorCategory }
      })
  )
  shortcutPresenter = new ShortcutPresenter(desktopSettings, windowPresenter, publishDeepchatEvent)
  fileService = new FileService(dependencies.settingsStore)
  ocrSettings = new OcrSettings(dependencies.settingsStore, publishDeepchatEvent)
  const toolchainHomeDir = app.getPath('home')
  const toolchainService = ToolchainService.initialize({
    appPath: app.getAppPath(),
    userDataDir: app.getPath('userData'),
    env: mergeDetectionEnv(process.env, toolchainHomeDir, process.platform),
    allowProbe: () => !dependencies.privacySettings.isEnabled(),
    onProgress: (progress) =>
      publishDeepchatEvent('toolchains.progress', { ...progress, version: Date.now() }),
    onMissing: (missing) =>
      publishDeepchatEvent('toolchains.missing', { missing, version: Date.now() }),
    onStateChanged: (kind?: ToolchainKind) => {
      publishDeepchatEvent('toolchains.changed', { version: Date.now() })
      ocrRuntimeService?.refreshAvailability(kind)
      const state = ToolchainService.getInstance().getState()
      if (state.node.source === 'unconfigured' && state.uv.source === 'unconfigured') {
        return
      }
      void mcpService?.retryUnstartedEnabledServers().catch((error) => {
        logger.warn('[ToolchainService] Failed to retry MCP servers after PATH refresh', error)
      })
    }
  })
  if (process.platform !== 'win32') {
    void getShellEnvironment()
      .then((shellEnv) => {
        toolchainService.updateDetectionEnv(
          mergeDetectionEnv(shellEnv, toolchainHomeDir, process.platform)
        )
      })
      .catch((error) => {
        logger.warn('[ToolchainService] Failed to refresh login-shell PATH', error)
      })
  }
  ocrRuntimeService = new OcrRuntimeService({
    appPath: app.getAppPath(),
    isPackaged: app.isPackaged,
    nodeRuntimePath: null,
    resolveNode: () => {
      const resolved = toolchainService.resolve('node', { purpose: 'ocr' })
      if (!resolved.version) {
        throw new ToolchainResolutionError(
          'node',
          'version_mismatch',
          'OCR Node version is unavailable'
        )
      }
      return { executable: resolved.node, version: resolved.version }
    },
    tempBaseDir: app.getPath('temp'),
    userDataDir: app.getPath('userData')
  })
  cliOcrService = new CliOcrService({
    appVersion: app.getVersion(),
    ocrRuntime: ocrRuntimeService,
    artifactSpool,
    log: logger
  })
  const attachmentRouter = new AttachmentCapabilityRouter({
    extraction: ocrRuntimeService,
    getAutomaticOcrEnabled: () => ocrSettings.getAutomaticExtractionEnabled(),
    getBackendPreference: () => ocrSettings.getBackend(),
    getMaxFileSize: () => dependencies.settingsStore.get<number>('maxFileSize') ?? 30 * 1024 * 1024,
    onDiagnostic: (event) => {
      if (traceSettings.isEnabled()) {
        logger.info('[OCR] attachment representation resolved', event)
      }
    }
  })
  const syncSettings = new SyncSettings(
    dependencies.settingsStore,
    dependencies.secretStore,
    publishDeepchatEvent
  )
  const hookSettings = new HookSettings(dependencies.settingsStore)
  const knowledgeSettings = new KnowledgeSettings(
    dependencies.settingsStore,
    dependencies.mcpSettings
  )
  const dimProfileBackups = new DimProfileBackups({
    runtimeRoot: path.join(nativeRuntimeRoot, 'dim'),
    profileRoot: app.getPath('userData'),
    temporaryRoot: app.getPath('temp'),
    host: dimHost,
    readers: () => dimAgent.runtime
  })
  syncService = new SyncService(
    syncSettings,
    mainDatabase,
    settingsDatabase,
    providerDatabase,
    publishDeepchatEvent,
    (source, target, password) =>
      databaseSecurityService.decryptLegacyBackup(source, target, password),
    dimProfileBackups
  )
  const syncTokenStorage = {
    protectToken: (token: string) => {
      if (
        !safeStorage.isEncryptionAvailable() ||
        (process.platform === 'linux' && safeStorage.getSelectedStorageBackend() === 'basic_text')
      ) {
        throw new Error('sync.error.safeStorageUnavailable')
      }
      return safeStorage.encryptString(token).toString('base64')
    },
    revealToken: (wrapped: string) => safeStorage.decryptString(Buffer.from(wrapped, 'base64'))
  }
  syncPeerService = new SyncPeerService({
    directory: path.join(app.getPath('userData'), 'sync-peer'),
    replicaId: () => syncReplica!.replicaId,
    ...syncTokenStorage,
    isLocalDatabaseEncrypted: () => Boolean(mainDatabase.getDatabasePassword()),
    importSnapshot: (filePath, mode) => {
      if (databaseMaintenanceState !== 'running') throw new Error('sync.tunnel.error.busy')
      return runDatabaseMaintenance((database) =>
        syncService.importBackupFile(filePath, mode, database)
      )
    }
  })
  const syncAppliedSessions = new Set<string>()
  syncReplica = new SyncReplicaStore({
    database: () => mainDatabase.getDatabase(),
    directory: path.join(app.getPath('userData'), 'sync-replica'),
    nativeProfiles: true,
    canApply: (kind, id) =>
      databaseMaintenanceState === 'running' &&
      (kind === 'session'
        ? !syncActiveSessions.has(id) &&
          !sessionData.pendingInputs.hasUnconsumedInputs(id) &&
          !sessionData.database.dimScopeChangesTable.get(id) &&
          sessionData.database.dimInputIntentsTable.pending(id).length === 0 &&
          (syncAppliedSessions.has(id) || !sessionDeletionGate.hasActiveOperations(id))
        : syncActiveSessions.size === 0 &&
          !sessionDeletionGate.hasActiveOperationsOutside(syncAppliedSessions)),
    guard: async (units, operation) => {
      const ids = [
        ...new Set(units.filter((unit) => unit.kind === 'session').map((unit) => unit.id))
      ].sort()
      const apply = async (index: number): Promise<ReturnType<typeof operation>> => {
        if (index === ids.length) return operation()
        const id = ids[index]
        if (
          syncActiveSessions.has(id) ||
          sessionData.pendingInputs.hasUnconsumedInputs(id) ||
          sessionData.database.dimScopeChangesTable.get(id) ||
          sessionData.database.dimInputIntentsTable.pending(id).length > 0 ||
          sessionDeletionGate.hasActiveOperations(id)
        )
          return false
        return sessionDeletionGate.runWithSessionDeletion(id, async () => {
          if (syncActiveSessions.has(id)) return false
          if (sessionData.database.dimSessionBindingsTable.get(id)) await dimAgent.runtime.close(id)
          else await dimAgent.backend.cleanupSession(toAppSessionId(id))
          await acpAgentRuntime.cleanupSession(toAppSessionId(id))
          syncAppliedSessions.add(id)
          try {
            return await apply(index + 1)
          } finally {
            syncAppliedSessions.delete(id)
          }
        })
      }
      return apply(0)
    },
    applied: (kind, id, deleted) => {
      if (kind === 'session')
        publishDeepchatEvent('sessions.updated', {
          sessionIds: [id],
          reason: deleted ? 'deleted' : 'synced'
        })
      if (kind === 'provider') {
        providerSettings.invalidateSyncCaches()
        providerRuntime.handleProviderAtomicUpdate({
          operation: 'remove',
          providerId: id,
          requiresRebuild: true
        })
        const provider = providerSettings.getProviderById(id)
        if (provider)
          providerRuntime.handleProviderAtomicUpdate({
            operation: 'add',
            providerId: id,
            provider,
            requiresRebuild: false
          })
        publishDeepchatEvent('providers.changed', {
          reason: 'providers',
          providerIds: [id],
          version: Date.now()
        })
        publishDeepchatEvent('models.changed', {
          reason: 'runtime-refresh',
          providerId: id,
          version: Date.now()
        })
      }
      if (kind === 'setting' && id === 'customPrompts') promptSettings.invalidateSyncCache()
      if (kind === 'setting') {
        const key = (
          [
            'autoCompactionEnabled',
            'autoCompactionTriggerThreshold',
            'autoCompactionRetainRecentPairs',
            'copyWithCotEnabled'
          ] as const
        ).find((value) => value === id)
        if (key) {
          const values = {
            autoCompactionEnabled: agentDefaults.getAutoCompactionEnabled(),
            autoCompactionTriggerThreshold: agentDefaults.getAutoCompactionTriggerThreshold(),
            autoCompactionRetainRecentPairs: agentDefaults.getAutoCompactionRetainRecentPairs(),
            copyWithCotEnabled: desktopSettings.getCopyWithCotEnabled()
          }
          publishDeepchatEvent('settings.changed', {
            changedKeys: [key],
            version: Date.now(),
            values: { [key]: values[key] }
          })
        }
      }
      const refresh = async () => {
        if (kind === 'agent')
          await emitAgentCatalogChanged(agentSettings, publishDeepchatEvent, [id])
        if (kind === 'mcp') {
          mcpService.handleConfigChanged()
          publishDeepchatEvent('mcp.config.changed', {
            mcpServers: await dependencies.mcpSettings.getMcpServers(),
            mcpEnabled: await dependencies.mcpSettings.getMcpEnabled(),
            version: Date.now()
          })
          refreshDimTools()
        }
        if (kind === 'setting' && id === 'customPrompts')
          publishDeepchatEvent('config.customPrompts.changed', {
            prompts: await promptSettings.getCustomPrompts(),
            version: Date.now()
          })
        if (kind === 'setting' && (id === 'systemPrompts' || id === 'default_system_prompt'))
          await promptSettings.publishSystemPromptState()
      }
      void refresh().catch((error) =>
        logger.warn('[Sync] Could not refresh imported settings', error)
      )
      publishDeepchatEvent('sync.device.changed', { version: Date.now() })
    }
  })
  const nativeReplica = new SyncReplicaNative({
    root: app.getPath('userData'),
    database: () => mainDatabase.getDatabase(),
    backups: dimProfileBackups,
    host: dimHost,
    readers: () => dimAgent.runtime,
    exportGuard: async <T>(batch: SyncBatch, operation: () => Promise<T>): Promise<T> => {
      const ids = [
        ...new Set(batch.units.filter((unit) => unit.kind === 'session').map((unit) => unit.id))
      ].sort()
      const acquire = async (index: number): Promise<T> => {
        if (databaseMaintenanceState !== 'running') throw new Error('sync.tunnel.error.busy')
        if (index === ids.length) return operation()
        const id = ids[index]
        if (
          syncActiveSessions.has(id) ||
          sessionData.pendingInputs.hasUnconsumedInputs(id) ||
          sessionData.database.dimScopeChangesTable.get(id) ||
          sessionData.database.dimInputIntentsTable.pending(id).length > 0 ||
          sessionDeletionGate.hasActiveOperations(id)
        )
          throw new Error('sync.tunnel.error.busy')
        return sessionDeletionGate.runWithSessionDeletion(id, async () => {
          if (syncActiveSessions.has(id) || sessionData.pendingInputs.hasUnconsumedInputs(id))
            throw new Error('sync.tunnel.error.busy')
          return acquire(index + 1)
        })
      }
      return acquire(0)
    }
  })
  const replicaEndpoint = new SyncReplicaEndpoint({
    store: syncReplica,
    native: nativeReplica,
    directory: path.join(app.getPath('userData'), 'sync-host'),
    hostId: () => syncHostService.getHostId(),
    available: () =>
      databaseMaintenanceState === 'running' &&
      !syncService.isBackupInProgress() &&
      !mainDatabase.getDatabasePassword()
  })
  automaticSync = new AutomaticSync({
    store: syncReplica,
    native: nativeReplica,
    directory: path.join(app.getPath('userData'), 'sync-peer'),
    connection: () => syncPeerService.connection(),
    available: () =>
      databaseMaintenanceState === 'running' &&
      !syncService.isBackupInProgress() &&
      !mainDatabase.getDatabasePassword(),
    isEncrypted: () => Boolean(mainDatabase.getDatabasePassword()),
    changed: () => publishDeepchatEvent('sync.device.changed', { version: Date.now() })
  })
  syncPeerService.automatic = automaticSync
  syncHostService = new SyncHostService({
    changed: () => publishDeepchatEvent('sync.device.changed', { version: Date.now() }),
    replica: replicaEndpoint,
    resolveCloudflared: () => toolchainService.resolve('cloudflared').cloudflared,
    ...syncTokenStorage,

    createBackup: () => {
      if (databaseMaintenanceState !== 'running') throw new Error('sync.tunnel.error.busy')
      return syncService.createHostBackup()
    },
    getFolderPath: () => syncSettings.getFolderPath(),
    getUserDataPath: () => app.getPath('userData'),
    getAppVersion: () => app.getVersion(),
    logger
  })
  notificationService = new NotificationService(desktopSettings, publishDeepchatEvent)
  trayPresenter = new TrayPresenter(desktopSettings, windowPresenter)
  dialogService = new DialogService(publishDeepchatEvent)
  agentPreviewCoordinator = new AgentPreviewCoordinator()
  yoBrowserPresenter = new YoBrowserPresenter(
    windowPresenter,
    publishDeepchatEvent,
    agentPreviewCoordinator
  )
  computerUsePreviewPresenter = new ComputerUsePreviewPresenter(
    windowPresenter,
    agentPreviewCoordinator
  )

  const dbDir = path.join(app.getPath('userData'), 'app_db')
  knowledgeService = new KnowledgeService({
    config: knowledgeSettings,
    storageRoot: dbDir,
    files: fileService,
    dialog: dialogService,
    embeddings: providerRuntime,
    events: {
      publishFileUpdated: (file) =>
        publishDeepchatEvent('knowledge.file.updated', { ...file, version: Date.now() }),
      publishFileProgress: (fileId, progress) =>
        publishDeepchatEvent('knowledge.file.progress', {
          fileId,
          ...progress,
          version: Date.now()
        })
    }
  })
  const pluginRuntimeSupervisor = new PluginRuntimeSupervisor()
  const dimHtmlRender = new DimHtmlRender({
    database: sessionData.database,
    host: dimHost,
    synchronize: (id) => dimAgent.runtime.synchronize(id)
  })
  mcpService = new McpService(
    providerSettings,
    agentSettings,
    promptSettings,
    dependencies.mcpSettings,
    dependencies.privacySettings,
    createInMemoryServerFactory({
      sqlitePresenter: sessionData.database,
      sessions: appSessionService,
      transcript: sessionData.transcript,
      settings: sessionData.settings,
      locale: desktopSettings,
      promptSettings,
      knowledgeSettings,
      knowledgeService: knowledgeService
    }),
    providerRuntime,
    () => refreshDimTools(),
    semanticNotifications,
    publishDeepchatEvent,
    (data, options) => deviceService.cacheImage(data, options),
    pluginRuntimeSupervisor,
    computerUsePreviewPresenter,
    {
      registry: dependencies.mcpAppSandboxRegistry,
      permissionBroker: toolPermissionBroker,
      getPermissionMode: async (conversationId) =>
        sessionData.settings.get(conversationId)?.permission_mode ?? 'default',
      validateSource: (input) => {
        const message = sessionData.database.deepchatMessagesTable.get(input.messageId)
        return Boolean(
          message?.session_id === input.conversationId &&
          sessionData.database.deepchatAssistantBlocksTable.matchesMcpAppSource(
            input.messageId,
            input.blockId,
            input.descriptor,
            input.toolInput
          )
        )
      },
      readHtmlRenderSource: (input) => {
        if (sessionData.database.dimSessionBindingsTable.get(input.conversationId))
          return dimHtmlRender.source(input)
        const message = sessionData.database.deepchatMessagesTable.get(input.messageId)
        return message?.session_id === input.conversationId
          ? sessionData.database.deepchatAssistantBlocksTable.readHtmlRenderSource(
              input.messageId,
              input.blockId
            )
          : null
      },
      listHtmlRenderSections: async (conversationId, panelId) =>
        sessionData.database.dimSessionBindingsTable.get(conversationId)
          ? ((await dimHtmlRender.panel(conversationId, panelId))?.sections ?? [])
          : sessionData.database.deepchatAssistantBlocksTable.listHtmlRenderSections(
              conversationId,
              panelId
            ),
      persistModelContext: (messageId, blockId, descriptor, toolInput, context) =>
        sessionData.database.deepchatAssistantBlocksTable.updateMcpAppModelContext(
          messageId,
          blockId,
          descriptor,
          toolInput,
          context
        )
    },
    () => reportMainStartupComponentFailure(dependencies.startupRunId, 'mcp', 'unknown')
  )
  await noteNodeDemandFromMcp(dependencies.mcpSettings, toolchainService).catch((error) => {
    logger.warn('[ToolchainService] Failed to note MCP Node demand', error)
  })
  const deeplinkActions = createDeeplinkActions({
    window: windowPresenter,
    config: providerSettings,
    mcp: mcpService,
    notifications: semanticNotifications
  })
  deeplinkService = new DeeplinkService(
    deeplinkActions.desktop,
    deeplinkActions.mcp,
    deeplinkActions.provider
  )

  workspaceService = new WorkspaceService(fileService, fileWatcherService, {
    publishInvalidated: (event) => publishDeepchatEvent('workspace.invalidated', event),
    publishWatchStatusChanged: (event) =>
      publishDeepchatEvent('workspace.watch.status.changed', event)
  })

  const skillSessionStatePort: SkillSessionStatePort = {
    hasNewSession: async (conversationId) => Boolean(await sessionQuery.getSession(conversationId)),
    getPersistedNewSessionSkills: (conversationId) =>
      sessionData.database.newSessionsTable.getActiveSkills(conversationId),
    setPersistedNewSessionSkills: (conversationId, skills) => {
      sessionData.database.newSessionsTable.updateActiveSkills(conversationId, skills)
      projectDatabase.newEnvironmentsTable.syncForSession(conversationId)
      projectService.notifyEnvironmentProjectionChanged()
    },
    repairImportedLegacySessionSkills: async (conversationId) => {
      return await legacyChatImportService.repairImportedLegacySessionSkills(conversationId)
    }
  }
  skillService = new SkillService(
    skillSettings,
    skillSessionStatePort,
    fileWatcherService,
    publishDeepchatEvent,
    {
      isDeepChatAgent: async (agentId) =>
        (await agentSettings.getAgent(agentId))?.type === 'deepchat',
      listDeepChatAgents: async () =>
        (await agentSettings.listAgents())
          .filter((agent) => agent.type === 'deepchat')
          .map((agent) => ({
            id: agent.id,
            enabledSkillNames: agent.config?.enabledSkillNames,
            protected: agent.protected
          })),
      getSessionAgentId: async (sessionId) =>
        (await sessionQuery.getSession(sessionId))?.agentId ?? null,
      getSessionProjectDir: async (sessionId) =>
        (await sessionQuery.getSession(sessionId))?.projectDir ?? null,
      listSessions: async () =>
        (await sessionQuery.listSessions({ includeSubagents: true })).map((session) => ({
          id: session.id,
          agentId: session.agentId
        }))
    }
  )
  cliSkillService = new CliSkillService({
    skills: skillService,
    agentExists: async (agentId) => (await agentSettings.getAgent(agentId))?.type === 'deepchat',
    recordSettingsActivity: (input) => {
      void settingsDatabase.recordSettingsActivity(input).catch((error) => {
        logger.warn('[SettingsActivity] Failed to record CLI Skill activity:', error)
      })
    },
    log: logger
  })

  const agentInvocationAdmission = new AgentInvocationAdmission(undefined, undefined, {
    observationsEnabled: () => mainLogger.isOutputEnabled(),
    observe: (observation) => {
      switch (observation.type) {
        case 'queued':
          mainLogger.emit('agent.admission.queued', observation)
          break
        case 'granted':
          mainLogger.emit('agent.admission.granted', observation)
          break
        case 'released':
          mainLogger.emit('agent.admission.released', observation)
          break
        case 'rejected':
          mainLogger.emit('agent.admission.rejected', observation)
          break
        case 'closed':
          mainLogger.emit('agent.admission.closed', observation)
          break
      }
    }
  })
  const resolveConversationExecutionAuthorityNow = (conversationId: string) => {
    const session = appSessionService.get(conversationId)
    if (!session) return null
    const resolveAgentConfig = (agentId: string) => {
      const config = agentRepository.resolveDeepChatAgentConfig(agentId)
      return {
        ...config,
        disabledAgentTools: Array.isArray(config.disabledAgentTools)
          ? config.disabledAgentTools
          : [...DEFAULT_DISABLED_AGENT_TOOLS]
      }
    }
    const agentType = agentRepository.getAgentType(session.agentId)
    const agentConfig = resolveAgentConfig(session.agentId)
    const persistedDisabledAgentTools = appSessionService.getDisabledAgentTools(session.id)
    let authority = composeSubagentAuthority({
      disabledAgentTools: persistedDisabledAgentTools,
      enabledMcpServerIds: agentConfig.enabledMcpServerIds
    })
    if (session.sessionKind === 'subagent') {
      const parentSessionId = session.parentSessionId?.trim()
      const parent = parentSessionId ? appSessionService.get(parentSessionId) : null
      if (!parent || parent.sessionKind !== 'regular') {
        throw new Error(`Subagent Session ${session.id} has no resolvable parent tool policy.`)
      }
      authority = composeSubagentAuthority(
        { disabledAgentTools: persistedDisabledAgentTools },
        { disabledAgentTools: appSessionService.getDisabledAgentTools(parent.id) },
        resolveAgentConfig(parent.agentId),
        agentConfig
      )
    }
    return {
      sessionId: session.id,
      agentId: session.agentId,
      projectDir: session.projectDir ?? null,
      sessionKind: session.sessionKind,
      disabledAgentTools: authority.disabledAgentTools,
      enabledMcpServerIds: authority.enabledMcpServerIds,
      subagentCapability: resolveDeepChatSubagentCapability({
        agentType,
        sessionKind: session.sessionKind,
        agentPolicyEnabled: agentConfig.subagentEnabled === true,
        slots: normalizeDeepChatSubagentSlots(agentConfig.subagents)
      })
    }
  }
  const agentToolDependencies: AgentToolDependencies = {
    readSession: (callerSessionId, input) =>
      sessionData.sessionReferences.read(callerSessionId, input),
    htmlRenderPanels: {
      measurePanel: (conversationId, panelId) =>
        sessionData.database.dimSessionBindingsTable.get(conversationId)
          ? dimHtmlRender.panel(conversationId, panelId)
          : sessionData.database.deepchatAssistantBlocksTable.measureHtmlRenderPanel(
              conversationId,
              panelId
            )
    },
    agentInvocationAdmission,
    sessions: {
      resolveConversationWorkdir: async (conversationId) => {
        try {
          const session = await sessionQuery.getSession(conversationId)
          const normalized = session?.projectDir?.trim()
          if (normalized) {
            return normalized
          }
        } catch (error) {
          console.warn('[Main] Failed to resolve new session workdir:', {
            conversationId,
            error
          })
        }

        return null
      },
      resolveConversationExecutionAuthorityNow,
      resolveConversationExecutionAuthority: async (conversationId) =>
        resolveConversationExecutionAuthorityNow(conversationId),
      resolveConversationSessionInfo: async (conversationId) => {
        const session = await sessionQuery.getSession(conversationId)
        if (!session) {
          return null
        }

        const agent = await agentSettings.getAgent(session.agentId)
        const agentType = await agentSettings.getAgentType(session.agentId)
        const permissionMode = await sessionAssignment.getPermissionMode(session.id)
        const generationSettings = await sessionAssignment.getSessionGenerationSettings(session.id)
        const disabledAgentTools = await sessionAssignment.getSessionDisabledAgentTools(session.id)
        const activeSkills = await skillService.getActiveSkills(session.id)
        const agentConfig = await agentSettings.resolveDeepChatAgentConfig(session.agentId)
        const availableSubagentSlots = normalizeDeepChatSubagentSlots(agentConfig.subagents)
        const subagentCapability = resolveDeepChatSubagentCapability({
          agentType,
          sessionKind: session.sessionKind,
          agentPolicyEnabled: agentConfig.subagentEnabled === true,
          slots: availableSubagentSlots
        })

        return {
          sessionId: session.id,
          agentId: session.agentId,
          agentName: agent?.name?.trim() || session.agentId,
          agentType,
          providerId: session.providerId,
          modelId: session.modelId,
          projectDir: session.projectDir ?? null,
          permissionMode,
          orchestrationPolicy: session.orchestrationPolicy,
          toolModeOverride: session.toolModeOverride ?? null,
          generationSettings,
          disabledAgentTools,
          activeSkills,
          sessionKind: session.sessionKind,
          parentSessionId: session.parentSessionId ?? null,
          subagentMeta: session.subagentMeta ?? null,
          subagentCapability,
          status: session.status
        }
      }
    },
    memory: {
      isMemoryEnabled: (agentId) => memoryService.isEnabled(agentId),
      rememberMemory: async (agentId, input, sourceSession, model, beforeMutation) =>
        memoryService.rememberMemory(
          {
            kind: input.kind,
            category: input.category,
            content: input.content,
            importance: input.importance
          },
          { agentId, sourceSession },
          model,
          beforeMutation
        ),
      recallMemory: async (agentId, query, scopeContext) => {
        const items = await memoryService.recall(agentId, query, undefined, scopeContext)
        return items.map((item) => ({
          id: item.id,
          kind: item.kind,
          content: item.content
        }))
      },
      forgetMemory: async (agentId, memoryId, beforeMutation) =>
        await memoryService.forgetMemory(agentId, memoryId, beforeMutation)
    },
    subagents: {
      createSubagentSession: async (input) => {
        const created = await sessionLifecycle.createSubagentSession(input)
        return await agentToolDependencies.sessions.resolveConversationSessionInfo(created.id)
      },
      linkSubagentTape: async (input) => await sessionAssignment.linkSubagentTape(input),
      sendConversationMessage: async (conversationId, content) => {
        await sessionTurn.sendMessage(conversationId, content)
      },
      cancelConversation: async (conversationId) => {
        await sessionTurn.cancelGeneration(conversationId)
      },
      subscribeSessionRuntimeUpdates: (listener) => sessionRuntimeEvents.subscribe(listener)
    },
    liveDelegation: createLivePort(() => liveDelegationService),
    skills: skillService,
    skillExecutionAuthority: new SkillExecutionAuthorityResolver({
      tape: createSkillExecutionAuthorityTapePort(sessionData.tapeStore),
      environments: skillService
    }),
    browser: yoBrowserPresenter.toolHandler,
    files: {
      getMimeType: (filePath) => fileService.getMimeType(filePath),
      prepareFileCompletely: (absPath, typeInfo, contentType) =>
        fileService.prepareFileCompletely(absPath, typeInfo, contentType)
    },
    provider: {
      executeWithRateLimit: (providerId, options) =>
        providerRuntime.executeWithRateLimit(providerId, options),
      generateCompletionStandalone: (
        providerId,
        messages,
        modelId,
        temperature,
        maxTokens,
        options
      ) =>
        providerRuntime.generateCompletionStandalone(
          providerId,
          messages,
          modelId,
          temperature,
          maxTokens,
          options
        ),
      generateImageStandalone: (providerId, prompt, modelId, imageOptions, options) =>
        providerRuntime.generateImageStandalone(providerId, prompt, modelId, imageOptions, options)
    },
    cacheImage: (data, options) => deviceService.cacheImage(data, options),
    desktop: {
      createSettingsWindow: () => windowPresenter.createSettingsWindow(),
      sendToWindow: (windowId, channel, ...args) =>
        windowPresenter.sendToWindow(windowId, channel, ...args),
      sendSettingsNavigation: (windowId, navigation) =>
        windowPresenter.sendSettingsNavigation(windowId, navigation)
    },
    permissions: {
      getApprovedFilePaths: (conversationId, requiredPermission, provisionalLeaseId) =>
        filePermissionService.getApprovedPaths(
          conversationId,
          requiredPermission,
          provisionalLeaseId
        ),
      consumeSettingsApproval: (conversationId, toolName, provisionalLeaseId) =>
        settingsPermissionService.consumeApproval(conversationId, toolName, provisionalLeaseId)
    }
  }

  const dimToolCatalog = new DimToolCatalog({
    host: dimHost,
    models: dimModels,
    cwd: app.getPath('home'),
    defaultModel: async () => {
      for (const entry of await providerSettings.getAllEnabledModels()) {
        if (providerSettings.getProviderById(entry.providerId)?.apiType === 'acp') continue
        const model = entry.models.find((model) => {
          const type = providerSettings.getModelConfig(model.id, entry.providerId).type
          return !type || type === 'chat'
        })
        if (model) return { providerId: entry.providerId, modelId: model.id }
      }
      return null
    }
  })

  toolService = new ToolService({
    nativeToolDefinitions: () => dimToolCatalog.definitions(),
    mcpService: mcpService,
    providerSettings: providerSettings,
    settings: dependencies.settingsStore,
    agentSettings,
    skillSettings,
    desktopSettings,
    commandPermissionHandler,
    commandEnvironment: agentCliCommandAccess,
    permissionBroker: toolPermissionBroker,
    liveDelegationConsent,
    agentTools: agentToolDependencies,
    effectObserver: {
      beforeToolAuthorization: async (observation, signal) => {
        const permissionMode = await liveDelegationService.beforeToolAuthorization(
          observation,
          signal
        )
        return permissionMode ? { permissionMode } : null
      },
      beforeToolExecution: async (observation, signal) => {
        await liveDelegationService.beforeToolExecution(observation, signal)
      }
    }
  })

  const pluginSettingsWindow = new PluginSettingsWindow()
  const focusMainWindowForPlugin = (): void => {
    const targetWindow = windowPresenter.mainWindow ?? windowPresenter.getAllWindows()[0]
    if (targetWindow && !targetWindow.isDestroyed()) {
      windowPresenter.show(targetWindow.id, true)
      return
    }
    activateAppOnMac()
  }
  freefallPermissionGuideWindow = new FreefallPermissionGuideWindow({
    getLanguage: () => desktopSettings.getLanguage(),
    getTheme: () => (desktopSettings.getCurrentThemeIsDark() ? 'dark' : 'light'),
    getAnchorBounds: () => {
      const targetWindow = windowPresenter.mainWindow ?? windowPresenter.getAllWindows()[0]
      if (!targetWindow || targetWindow.isDestroyed()) {
        return null
      }
      return targetWindow.getBounds()
    },
    checkPermissions: async () => {
      const result = await pluginService.invokeAction(
        FREEFALL_PLUGIN_ID,
        'runtime.checkPermissions',
        { fresh: true }
      )
      const parsed = parseFreefallPermissionsSnapshot(result.data)
      if (parsed) {
        return parsed
      }
      const getSystemVersion = (process as NodeJS.Process & { getSystemVersion?: () => string })
        .getSystemVersion
      const macosVersion =
        process.platform === 'darwin' && typeof getSystemVersion === 'function'
          ? getSystemVersion.call(process).trim() || undefined
          : undefined
      return {
        platform: process.platform,
        ...(macosVersion
          ? {
              macosVersion,
              accessibilityTier: resolveMacosAccessibilityTier(macosVersion)
            }
          : {}),
        accessibility: 'unknown',
        screenRecording: 'unknown',
        inputMonitoring: 'unknown',
        checkedAt: Date.now(),
        error: result.error || 'Permission check failed'
      }
    },
    openSystemSettings: async (permission) => {
      const result = await pluginService.invokeAction(
        FREEFALL_PLUGIN_ID,
        'runtime.openPermissionGuide',
        {
          permission,
          openFloatingGuide: false,
          requestSystemRegistration: true
        }
      )
      if (!result.ok) {
        throw new Error(result.error || 'Failed to open macOS System Settings')
      }
    },
    revealHelper: async () => {
      const result = await pluginService.invokeAction(FREEFALL_PLUGIN_ID, 'runtime.revealHelper')
      if (!result.ok) {
        throw new Error(result.error || 'Failed to reveal Freefall helper in Finder')
      }
    },
    focusMainWindow: focusMainWindowForPlugin
  })
  pluginService = new PluginService({
    nowledgeMem: nowledgeMemConnections,
    exportNowledgeSession: (input) => agentSessionExportService.submitToNowledgeMem(input),
    mcpSettings: dependencies.mcpSettings,
    mcpService: mcpService,
    skillService: skillService,
    settingsWindow: pluginSettingsWindow,
    permissionGuideWindow: freefallPermissionGuideWindow,
    focusMainWindow: focusMainWindowForPlugin,
    runtimeSupervisor: pluginRuntimeSupervisor
  })

  skillSyncService = new SkillSyncService(skillService, skillSettings, publishDeepchatEvent)

  hookService = new HookService(hookSettings, {
    getSession: (sessionId) => sessionQuery.getSession(sessionId)
  })
  const providerCatalogPort: ProviderCatalogPort = {
    getProviderModels: (providerId) => providerSettings.getProviderModels(providerId),
    getCustomModels: (providerId) => providerSettings.getCustomModels(providerId),
    getAgentType: async (agentId) => await agentSettings.getAgentType(agentId)
  }
  const sessionUiPort: SessionUiPort = {
    refreshSessionUi: () => {
      try {
        void floatingButtonPresenter.refreshWidgetState()
      } catch (error) {
        console.warn('[Main] Failed to refresh floating widget state:', error)
      }
    }
  }
  sessionPermissionPort = createSessionPermissionPort({
    agentCliTokenAuthority,
    commandPermissionService,
    filePermissionService,
    settingsPermissionService,
    toolPermissionBroker
  })
  const memoryDbDir = path.join(dbDir, 'AgentMemory')
  MemoryVectorStore.recoverQuarantinedStores(memoryDbDir)
  const memoryVectorDbPaths = (agentId: string) =>
    createMemoryVectorStorePaths(memoryDbDir, agentId)
  memoryService = new MemoryService({
    repository: createLivePort(() => memoryDatabase.agentMemoryTable),
    directiveRepository: createLivePort(() => memoryDatabase.agentMemoryDirectiveTable),
    auditRepository: createLivePort(() => memoryDatabase.agentMemoryAuditTable),
    resolveAgentConfig: (agentId) => agentRepository.resolveDeepChatAgentConfig(agentId),
    resolveAgentDefaultModel: (agentId) => {
      const config = agentRepository.resolveDeepChatAgentConfig(agentId)
      const model = config.assistantModel ?? config.defaultModelPreset
      return model?.providerId && model?.modelId
        ? { providerId: model.providerId, modelId: model.modelId }
        : null
    },
    isManagedAgent: (agentId) => agentRepository.getDeepChatAgentConfig(agentId) !== null,
    listManagedAgentConfigs: () => agentRepository.listResolvedDeepChatAgentConfigs(),
    listManagedMemoryAgentIds: () =>
      agentRepository
        .listAgents({ agentType: 'deepchat', enabled: true })
        .map((agent) => agent.id)
        .filter(
          (agentId) => agentRepository.resolveDeepChatAgentConfig(agentId).memoryEnabled === true
        ),
    ...createMemoryProviderBindings(providerRuntime),
    createVectorStore: (agentId, embedding, dimensions) => {
      if (!isSafeAgentId(agentId)) {
        throw new Error(`[Memory] refusing to open vector store for unsafe agentId: ${agentId}`)
      }
      return MemoryVectorStore.create(memoryVectorDbPaths(agentId), dimensions, embedding)
    },
    resetVectorStore: async (agentId) => {
      if (!isSafeAgentId(agentId)) {
        throw new Error(`[Memory] refusing to reset vector store for unsafe agentId: ${agentId}`)
      }
      MemoryVectorStore.destroyFiles(memoryVectorDbPaths(agentId))
    },
    markVectorStoreQuarantined: (agentId) => {
      if (!isSafeAgentId(agentId)) {
        throw new Error(
          `[Memory] refusing to quarantine vector store for unsafe agentId: ${agentId}`
        )
      }
      MemoryVectorStore.markQuarantined(memoryVectorDbPaths(agentId))
    },
    onMemoryChanged: (agentId, reason, context) =>
      publishDeepchatEvent('memory.updated', {
        agentId,
        reason,
        version: Date.now(),
        ...(typeof context?.memoryId === 'string' ? { memoryId: context.memoryId } : {}),
        ...(typeof context?.directiveId === 'string' ? { directiveId: context.directiveId } : {}),
        ...(typeof context?.sessionId === 'string' ? { sessionId: context.sessionId } : {}),
        ...(context?.createdIds?.length ? { createdIds: context.createdIds } : {})
      })
  })
  agentSettings.start()

  const publishSessionUpdate = (update: DeepChatInternalSessionUpdate): void => {
    sessionRuntimeEvents.publish(update)
    if (update.kind === 'status' && (update.status === 'idle' || update.status === 'error')) {
      void yoBrowserPresenter.releaseInactivePreview(update.sessionId).catch((error) => {
        logger.warn('[YoBrowser] Failed to release inactive preview', {
          sessionId: update.sessionId,
          error
        })
      })
    }
  }

  const notifySessionCompleted = (sessionId: string) => {
    const session = appSessionService.get(sessionId)
    if (session?.sessionKind !== 'regular' || resolveSessionRunId(sessionId) !== null) return
    void notificationService.showSessionCompletion(session).catch((error) => {
      logger.warn('[Notification] Failed to notify session completion', { sessionId, error })
    })
  }

  const desktopSessionState = new DesktopSessionState({
    database: sessionData.database,
    providerSettings,
    promptSettings
  })
  const dimIdentity = {
    getAgentId: (id: string) => appSessionService.get(id)?.agentId,
    getSessionKind: (id: string) => appSessionService.get(id)?.sessionKind ?? null
  }
  dimMemory = createDimMemoryRuntime({
    database: sessionData.database,
    host: dimHost,
    port: memoryService,
    identity: dimIdentity,
    transcript: sessionData.transcript,
    cursors: {
      getMemoryCursorOrderSeq: (id) => sessionData.settings.getMemoryCursorOrderSeq(id),
      updateMemoryCursorOrderSeq: (id, order) =>
        sessionData.settings.updateMemoryCursorOrderSeq(id, order),
      rewindMemoryCursorOrderSeq: (id, order) =>
        sessionData.settings.rewindMemoryCursorOrderSeq(id, order)
    }
  })
  const authorizeDimScope = (binding: { sessionId: string }) => {
    const session = appSessionService.get(binding.sessionId)
    if (!session || databaseMaintenanceState !== 'running')
      throw new Error('Desktop session is unavailable')
    const descriptor = agentRepository.getAgent(session.agentId)
    if (!descriptor || !descriptor.enabled || descriptor.agentType !== 'deepchat')
      throw new Error('Desktop agent is unavailable')
  }
  const dimMcpConfiguration = async (sessionId: string) => {
    const session = appSessionService.get(sessionId)
    if (!session) throw new Error('Desktop session is unavailable')
    const config = await agentSettings.resolveDeepChatAgentConfig(session.agentId)
    const [npmRegistry, uvRegistry] = await Promise.all([
      mcpService.getNpmRegistry(),
      mcpService.getUvRegistry()
    ])
    return mcpService.nativeSessionConfiguration(
      config.enabledMcpServerIds,
      async (_name, server) =>
        nativeMcpStdio(server, {
          home: app.getPath('home'),
          paths: ToolchainService.getInstance().resolvedBinDirs(),
          expand: (value) => RuntimeHelper.getInstance().expandPath(value),
          rewrite: (command, args) => ToolchainService.getInstance().rewriteCommand(command, args),
          npmRegistry,
          uvRegistry
        })
    )
  }
  const dimScopes = new DimScopes({ database: sessionData.database, host: dimHost })
  dimTools = new DimProductTools({
    owner: dimScopes.owner,
    database: sessionData.database,
    authorize: authorizeDimScope,
    catalog: createDimDesktopTools({
      desktop: new AgentToolManager({
        providerSettings,
        agentSettings,
        skillSettings,
        desktopSettings,
        dependencies: agentToolDependencies
      }),
      mcp: mcpService,
      cacheImage: agentToolDependencies.cacheImage,
      supportsVision: async (nativeSessionId) => {
        const { model } = await dimScopes.describe(nativeSessionId)
        const source = sessionData.database.dimProviderGrantsTable.get(model.providerId) ?? model
        return providerSettings.getModelConfig(source.modelId, source.providerId).vision
      },
      selection: async (id) => {
        const session = appSessionService.get(id)
        if (!session) throw new Error('Desktop session is unavailable')
        const { bridgeServerNames } = await dimMcpConfiguration(id)
        // Computer Use is enabled by its plugin. Its on-demand MCP process stays disabled
        // in ordinary MCP settings so only the runtime supervisor can launch it.
        const computerUsePluginId =
          process.platform === 'darwin' ? FREEFALL_PLUGIN_ID : CUA_PLUGIN_ID
        const computerUseServer = pluginRuntimeSupervisor
          .getAvailableToolCatalogs()
          .find((catalog) => catalog.pluginId === computerUsePluginId)?.serverName
        return {
          agentId: session.agentId,
          disabled: sessionData.settings.getDisabledAgentTools(id),
          computerUseServer,
          bridgeServerNames
        }
      }
    })
  })
  const dimSkills = new DimSkillContext({
    skills: skillService,
    catalog: new DimSkillCatalog(dimHost),
    session: (id) => appSessionService.get(id)
  })
  const dimPluginHooks = pluginService.contextHooks
    ? new DimPluginHooks({
        database: sessionData.database,
        host: dimHost,
        hooks: pluginService.contextHooks,
        resolve: dimScopes.context,
        prepareLegacy: (id) => dimAgent.prepareNative(id)
      })
    : undefined
  if (dimPluginHooks) pluginService.contextHooks?.useNative(dimPluginHooks)
  const resolveDimScope = async (
    request: Parameters<DimScopes['context']>[0],
    signal: AbortSignal
  ) => {
    const scope = await dimScopes.context(request, signal)
    if (scope.ref.sessionId !== scope.binding.dimSessionId && dimAgent) {
      const session = appSessionService.get(scope.binding.sessionId)
      if (!session) throw new Error('Desktop session is unavailable')
      const config = await agentSettings.resolveDeepChatAgentConfig(session.agentId)
      void dimAgent
        .setAutoCompaction(
          scope.ref,
          resolveAutoCompactionTriggerPercent(config.autoCompactionTriggerThreshold),
          false
        )
        .catch(() => {})
    }
    return scope
  }
  dimContext = new DimProductContext({
    database: sessionData.database,
    content: new DimContent(dimHost),
    resolve: resolveDimScope,
    authorize: authorizeDimScope,
    ownedPaths: async (sessionId, signal) => {
      signal.throwIfAborted()
      const description = await dimScopes.describe(sessionId)
      signal.throwIfAborted()
      return description.ownedPaths ?? []
    },
    promptHooks: () => pluginService.contextHooks?.promptHookKeys() ?? new Set(),
    prepare: async (binding, request, signal, resolved, allowedPromptHooks) => {
      const scope = resolved ?? (await dimScopes.context(request, signal))
      const skills = await dimSkills.contribute(binding, signal, scope.ref)
      const hooks = await dimPluginHooks?.contribute(
        binding,
        request,
        signal,
        scope,
        allowedPromptHooks
      )
      const finalize = hooks?.[dimContextFinalize]
      return {
        messages: [...skills.messages, ...(hooks?.messages ?? [])],
        receipts: [...(skills.receipts ?? []), ...(hooks?.receipts ?? [])],
        ...(finalize
          ? {
              [dimContextFinalize]: () => {
                const current = finalize()
                return {
                  messages: [...skills.messages, ...current.messages],
                  receipts: [...(skills.receipts ?? []), ...(current.receipts ?? [])]
                }
              }
            }
          : {})
      }
    },
    // Memory is assembled after the owned-root read, so it is the last authority of the request:
    // no asynchronous step runs between it and the reply, and a memory closed or archived during
    // the read is not returned.
    memory: (binding, request, signal) => dimMemory.contribute(binding, request, signal)
  })
  const publishDimSessionStatus = createSessionStatusProjection({
    publishEvent: publishDeepchatEvent,
    publishSessionUpdate,
    sessionUiPort
  })
  dimAgent = createDimAgent({
    database: sessionData.database,
    host: dimHost,
    state: desktopSessionState,
    hooks: hookService,
    models: dimModels,
    legacy: new DimLegacySource({
      database: sessionData.database,
      transcript: sessionData.transcript,
      tape: sessionData.legacyTape,
      summary: sessionData.settings,
      pending: sessionData.pendingInputs
    }),
    identity: async (id) => {
      const session = appSessionService.get(id)
      if (!session) throw new Error('Desktop session is unavailable')
      const agent = agentRepository.getAgent(session.agentId)
      const generation = sessionData.settings.get(id)
      return {
        name: agent?.name ?? session.agentId,
        description: agent?.description ?? '',
        cwd: session.projectDir ?? app.getPath('home'),
        toolMode: resolveToolMode(
          session.toolModeOverride ?? null,
          generation
            ? providerSettings.getCapabilitySnapshot({
                providerId: generation.provider_id,
                modelId: generation.model_id
              }).defaultToolMode
            : undefined
        ).mode
      }
    },
    autoCompactionPercent: async (id) => {
      const session = appSessionService.get(id)
      if (!session) throw new Error('Desktop session is unavailable')
      const config = await agentSettings.resolveDeepChatAgentConfig(session.agentId)
      return resolveAutoCompactionTriggerPercent(config.autoCompactionTriggerThreshold)
    },
    prepareInput: new DimInputPreparation({
      attachments: attachmentRouter,
      audio: async (id, part, prompt, signal) => {
        const before = sessionData.settings.get(id)
        const record = appSessionService.get(id)
        if (sessionData.database.dimScopeChangesTable.get(id))
          throw new Error('Desktop session is changing')
        if (!before || !record) throw new Error('Desktop session is not initialized')
        const binding = sessionData.database.dimSessionBindingsTable.get(id)
        const result = await dimAuxiliary.audioEvidence(
          before.provider_id,
          before.model_id,
          part,
          prompt,
          signal
        )
        const after = sessionData.settings.get(id)
        const current = sessionData.database.dimSessionBindingsTable.get(id)
        if (
          !after ||
          appSessionService.get(id)?.agentId !== record?.agentId ||
          appSessionService.get(id)?.projectDir !== record?.projectDir ||
          sessionData.database.dimScopeChangesTable.get(id) ||
          after.provider_id !== before.provider_id ||
          after.model_id !== before.model_id ||
          current?.dimSessionId !== binding?.dimSessionId ||
          current?.branchId !== binding?.branchId ||
          current?.generation !== binding?.generation
        )
          throw new Error('Audio preparation belongs to a replaced session configuration')
        return result
      },
      capabilities: (id) => {
        const row = sessionData.settings.get(id)
        if (!row) throw new Error('Desktop session is not initialized')
        const config = providerSettings.getModelConfig(row.model_id, row.provider_id)
        const capability = providerSettings.getCapabilitySnapshot({
          providerId: row.provider_id,
          modelId: row.model_id
        })
        return {
          vision: config.vision || config.type === ModelType.ImageGeneration,
          audio: capability.supportsAudioInput
        }
      }
    }).prepare,
    output: createDeepChatOutputProjection({
      publishEvent: publishDeepchatEvent,
      publishSessionUpdate
    }),
    publishStatus: publishDimSessionStatus,
    publishEvent: publishDeepchatEvent,
    completed: notifySessionCompleted,
    committed: dimMemory.observe,
    titleChanged: (sessionId, title) => {
      appSessionService.update(sessionId, { title })
      publishDeepchatEvent('sessions.updated', { sessionIds: [sessionId], reason: 'updated' })
    },
    failed: (sessionId, error) => {
      logger.error('[dim] Desktop projection failed', { sessionId, error })
      publishDimSessionStatus({ sessionId, status: 'error', changed: true, updatedAt: Date.now() })
    },
    mcpServers: async (binding) => (await dimMcpConfiguration(binding.sessionId)).servers,
    refreshTools: async (binding) => {
      await (
        await dimHost.start()
      ).call('session.deepchat_tools.refresh', {
        sessionId: binding.dimSessionId,
        branchId: binding.branchId
      })
    },
    closed: dimMemory.closed,
    invalidateHistory: (id, order) => dimMemory.coordinator.invalidateFromOrderSeq(id, order),
    beginDestroy: dimMemory.beginDestroy,
    finishDestroy: dimMemory.finishDestroy,
    deleteLegacyMetadata: (id) => sessionData.pendingInputs.deleteBySession(id)
  })
  sessionData.sessionReferences.setNativeSource(
    createDimSessionReferenceSource({
      database: sessionData.database,
      host: dimHost,
      synchronize: (id) => dimAgent.runtime.synchronize(id)
    })
  )
  const sessionTranscriptMutations = new SessionTranscriptMutations({
    transcript: sessionData.transcript,
    settings: sessionData.settings,
    pendingInputs: sessionData.pendingInputs,
    runtime: createDesktopTranscriptRuntime({
      database: sessionData.database,
      pending: sessionData.pendingInputs,
      cancel: (id) => acpAgentRuntime.cancel(toAppSessionId(id))
    }),
    native: {
      owns: (id) => {
        const session = appSessionService.get(id)
        return !!session && agentRepository.getAgent(session.agentId)?.agentType === 'deepchat'
      },
      mutations: dimAgent.mutations
    },
    runInTransaction: (operation) => sessionData.database.getDatabase().transaction(operation)()
  })
  acpAgentRuntime = new AcpAgentRuntime(
    acpRuntimeOwner,
    (input) =>
      createAcpCompatibilityDependencies(
        {
          providerRuntime,
          providerSettings,
          promptSettings,
          traceSettings,
          sessionStore: sessionData.settings,
          messageStore: sessionData.transcript,
          tape: sessionData.tapeStore,
          agentSettings,
          skillSettings,
          skillService,
          toolService,
          providerCatalogPort,
          commandShell: commandShellService,
          hookObserver: hookService,
          onSessionCompleted: notifySessionCompleted,
          output: createDeepChatOutputProjection({
            publishEvent: publishDeepchatEvent,
            publishSessionUpdate
          }),
          publishStatus: createSessionStatusProjection({
            publishEvent: publishDeepchatEvent,
            publishSessionUpdate,
            sessionUiPort
          })
        },
        input
      ),
    sessionData.pendingInputs,
    (sessionId) => {
      cronJobs?.notifySessionIdle(sessionId)
    }
  )
  agentManager = new AgentManager(
    agentRepository,
    appSessionService,
    {
      deepchat: createDeepChatAgentBackend({
        port: dimAgent.backend,
        transcript: sessionData.transcript,
        tape: sessionData.tape
      }),
      acp: createDirectAcpAgentBackend({
        runtime: acpAgentRuntime,
        sessionState: desktopSessionState,
        transcript: sessionData.transcript,
        tape: sessionData.tape,
        deleteDurableSession: async (sessionId) => {
          await acpSessionPersistence.deleteSessions(sessionId)
          sessionData.transcript.deleteBySession(sessionId)
          sessionData.settings.delete(sessionId)
        },
        resolveInput: async (sessionId, descriptor) => {
          const session = appSessionService.get(sessionId)
          const selection = sessionData.settings.get(sessionId)
          const compatibility =
            session &&
            agentRepository.getDeepChatAgentConfig(session.agentId) !== null &&
            selection?.provider_id === 'acp' &&
            resolveAcpAgentAlias(selection.model_id) === descriptor.id
          if (
            !session ||
            (resolveAcpAgentAlias(session.agentId) !== descriptor.id && !compatibility)
          ) {
            throw new AgentUnavailableError(descriptor.id, 'invalid-config', 'acp')
          }
          const agent = (await agentSettings.getAcpAgents()).find(
            (candidate) => candidate.id === descriptor.id && candidate.source === descriptor.source
          )
          if (!agent || !agent.command.trim()) {
            throw new AgentUnavailableError(descriptor.id, 'invalid-config', 'acp')
          }
          return {
            sessionId: toAppSessionId(session.id),
            descriptor,
            agent,
            scope: session.sessionKind === 'subagent' ? 'subagent' : 'regular',
            workdir: session.projectDir?.trim() ?? ''
          }
        }
      })
    },
    {
      compatibilityAcpAgent: (sessionId) => {
        const selection = sessionData.settings.get(sessionId)
        return selection?.provider_id === 'acp' ? selection.model_id : undefined
      }
    }
  )
  dimInspector = new DimTimelineInspector({
    database: sessionData.database,
    host: dimHost,
    content: new DimContent(dimHost)
  })
  sessionQuery = new SessionQuery({
    nativeInspector: dimInspector,
    sessions: appSessionService,
    runtime: {
      getAgentKind: (agentId) => agentManager.resolveBackend(agentId).kind,
      snapshot: async (sessionId, options) =>
        await agentManager.resolveSessionHandle(toAppSessionId(sessionId)).handle.snapshot(options),
      snapshotIfHydrated: async (sessionId) =>
        await agentManager.snapshotIfHydrated(toAppSessionId(sessionId)),
      waitForFirstTurnReady: async (sessionId, options) =>
        await agentManager
          .resolveSessionHandle(toAppSessionId(sessionId))
          .handle.waitForFirstTurnReady(options)
    },
    transcript: sessionData.transcript,
    tape: sessionData.tape,
    messages: createLivePort(() => sessionData.database.deepchatMessagesTable),
    searchResults: createLivePort(() => sessionData.database.deepchatMessageSearchResultsTable),
    traces: createLivePort(() => sessionData.database.deepchatMessageTracesTable),
    usesAgentTitle: (sessionId) => {
      const session = appSessionService.get(sessionId)
      return (
        (!!session && agentManager.resolveBackend(session.agentId).kind === 'deepchat') ||
        !!acpRuntimeOwner.peek()?.sessionController.getSession(toAppSessionId(sessionId))
          ?.extensions?.sessionTitle
      )
    },
    onTitleRenamed: async (sessionId, agentId, title) => {
      if (agentManager.resolveBackend(agentId).kind === 'acp')
        await acpRuntimeOwner
          .getOrCreate()
          .sessionController.markTitleManual(toAppSessionId(sessionId), agentId)
      else await dimAgent.rename(sessionId, title)
    },
    titles: providerRuntime,
    agentConfig: {
      getAssistantModel: async (agentId) => {
        const selection = await resolveAssistantModelSelection(
          {
            agentManager: agentManager,
            agentSettings
          },
          agentId,
          '',
          ''
        )
        return selection.providerId && selection.modelId ? selection : null
      }
    },
    events: {
      publish: (payload) => publishDeepchatEvent('sessions.updated', payload)
    },
    ui: sessionUiPort
  })
  desktopSessionBinding = new DesktopSessionBinding(sessionQuery)
  resolveBoundRendererIds = (sessionId) =>
    desktopSessionBinding.getWebContentsIdsForSession(sessionId)
  tabPresenter = new TabPresenter(windowPresenter, desktopSessionBinding, () =>
    deeplinkService.processStartupUrl()
  )
  ;(windowPresenter as WindowPresenter).bindTabPresenter(tabPresenter)
  floatingButtonPresenter = new FloatingButtonPresenter(
    agentSettings,
    desktopSettings,
    sessionQuery,
    desktopSessionBinding,
    windowPresenter as WindowPresenter,
    tabPresenter
  )
  sessionAssignmentPolicy = new SessionAssignmentPolicy(
    {
      resolveAgent: (agentId) => {
        const descriptor = agentManager.resolveBackend(agentId).descriptor
        return { id: descriptor.id, kind: descriptor.kind }
      }
    },
    {
      getDefaultModel: () => agentSettings.getDefaultModel(),
      getDefaultProjectPath: () => projectService.getDefaultProjectPath(),
      resolveDeepChatAgentConfig: async (agentId) =>
        await agentSettings.resolveDeepChatAgentConfig(agentId),
      isModelAvailable: (providerId, modelId) =>
        providerSettings.getProviderById(providerId)?.enable === true &&
        providerSettings.isKnownModel(providerId, modelId) &&
        providerSettings.getModelStatus(providerId, modelId)
    }
  )
  const clearNewAgentSessionSkills = skillService.clearNewAgentSessionSkills
  if (!clearNewAgentSessionSkills) {
    throw new Error('Skill presenter must provide session skill cleanup.')
  }
  sessionDeletion = new SessionDeletion({
    sessions: appSessionService,
    gate: sessionDeletionGate,
    orchestration: {
      prepareSessionDeletion: async (sessionId) =>
        await liveDelegationService.prepareSessionDeletion(sessionId)
    },
    runtime: {
      cleanupSessionBackends: async (sessionId) =>
        await agentManager.cleanupSessionBackends(sessionId),
      destroySessionBrowser: async (sessionId) =>
        await yoBrowserPresenter.destroySessionBrowser(sessionId),
      destroySessionTerminal: (sessionId) => sessionTerminalService.disposeSession(sessionId)
    },
    state: { destroySession: (id) => dimAgent.backend.destroySession(toAppSessionId(id)) },
    permissions: sessionPermissionPort,
    skills: {
      clearNewAgentSessionSkills: async (sessionId) =>
        await clearNewAgentSessionSkills.call(skillService, sessionId),
      completeNewAgentSessionSkillsDeletion: (sessionId) =>
        skillService.completeNewAgentSessionSkillsDeletion(sessionId)
    }
  })
  sessionAssignment = new SessionAssignment({
    toolPreferencesChanged: (id) => dimAgent.settings.refreshToolPreferences(id),
    sessions: appSessionService,
    runtime: {
      getSessionAgentKind: (sessionId) =>
        agentManager.resolveSessionBackend(sessionId).descriptor.kind,
      resolveSession: (sessionId) => agentManager.resolveSessionHandle(sessionId),
      resolveTransferSource: (sessionId) => agentManager.resolveTransferSource(sessionId),
      resolveDeepChatTransferTarget: (agentId) =>
        agentManager.resolveDeepChatTransferTarget(agentId),
      resolveSubagentFacet: (sessionId) => agentManager.resolveSubagentFacet(sessionId)
    },
    policy: sessionAssignmentPolicy,
    projection: sessionQuery,
    deletion: sessionDeletion,
    environment: {
      syncPath: (projectDir) => {
        projectDatabase.newEnvironmentsTable.syncPath(projectDir)
        projectService.notifyEnvironmentProjectionChanged()
      }
    },
    acp: acpAsLlmProviderSessionControl,
    agentLifecycle
  })
  sessionTurn = new SessionTurn({
    sessions: appSessionService,
    runtime: {
      resolveSession: (sessionId) => {
        const { handle } = agentManager.resolveSessionHandle(sessionId)
        const turn = {
          pending: handle.pending,
          toolInteractions: handle.toolInteractions,
          send: (input: Parameters<typeof handle.send>[0]) => handle.send(input),
          cancel: () => handle.cancel(),
          snapshot: () => handle.snapshot()
        }
        return handle.kind === 'deepchat'
          ? {
              ...turn,
              kind: handle.kind,
              compaction: {
                getSnapshot: () => handle.deepchat.getCompactionSnapshot(),
                compact: () => handle.deepchat.compact()
              },
              getContextOccupancy: () => handle.deepchat.getContextOccupancy(),
              isPendingQueueResumeAvailable: () => handle.deepchat.isPendingQueueResumeAvailable(),
              resumePendingQueue: () => handle.deepchat.resumePendingQueue(),
              retryPendingQueueInput: (itemId) => handle.deepchat.retryPendingQueueInput(itemId),
              ...(handle.deepchat.isBusy ? { isBusy: () => handle.deepchat.isBusy!() } : {})
            }
          : {
              ...turn,
              kind: handle.kind,
              prepare: (options) => handle.acp.prepare(options),
              isBusy: () => handle.acp.isBusy()
            }
      },
      getActiveGeneration: (sessionId) => agentManager.getActiveGeneration(sessionId),
      cancelGenerationByEventId: (sessionId, eventId) =>
        agentManager.cancelGenerationByEventId(sessionId, eventId),
      cancelSubmission: (sessionId, submissionId) =>
        agentManager.cancelSubmission(sessionId, submissionId)
    },
    transcript: {
      hasMessages: (sessionId) => sessionData.transcript.hasMessages(sessionId),
      clearMessages: (sessionId) => sessionTranscriptMutations.clearMessages(sessionId),
      prepareRetryMessage: (sessionId, messageId) =>
        sessionTranscriptMutations.prepareRetryMessage(sessionId, messageId),
      commitRetryMessage: (...args) => sessionTranscriptMutations.commitRetryMessage(...args),
      deleteMessage: (sessionId, messageId) =>
        sessionTranscriptMutations.deleteMessage(sessionId, messageId),
      editUserMessage: (sessionId, messageId, text, inlineItems) =>
        sessionTranscriptMutations.editUserMessage(sessionId, messageId, text, inlineItems)
    },
    workdir: sessionAssignment,
    projection: sessionQuery
  })
  sessionLifecycle = new SessionLifecycle({
    onRendererDestroyed: (webContentsId, callback) => {
      const target = electronWebContents.fromId(webContentsId)
      if (!target || target.isDestroyed()) {
        queueMicrotask(callback)
        return () => {}
      }
      target.once('destroyed', callback)
      return () => target.removeListener('destroyed', callback)
    },
    forkAcpSession: async (sourceId, targetId, messageId) => {
      const message = sessionData.transcript.getMessage(messageId)
      if (
        !message ||
        message.sessionId !== sourceId ||
        message.role !== 'assistant' ||
        message.status !== 'sent'
      )
        throw new Error('Fork requires a completed ACP assistant message')
      const metadata = JSON.parse(message.metadata) as { acp?: { turnId?: string } }
      const blocks = JSON.parse(message.content) as AssistantMessageBlock[]
      const anchors = blocks.flatMap((block) => {
        try {
          const meta = JSON.parse(String(block.extra?.providerOptionsJson ?? '{}'))
          return typeof meta.acp?.turnId === 'string' ? [meta.acp.turnId] : []
        } catch {
          return []
        }
      })
      const turnId = anchors.at(-1) ?? metadata.acp?.turnId
      if (!turnId) throw new Error('This message has no verified remote turn anchor')
      const result = await acpAgentRuntime.forkSession(
        toAppSessionId(sourceId),
        toAppSessionId(targetId),
        turnId,
        messageId
      )
      sessionData.transcript.importAcpHistory(
        targetId,
        result.agentId,
        result.remoteSessionId,
        result.history
      )
      await acpRuntimeOwner
        .getOrCreate()
        .sessionController.completeFork(toAppSessionId(sourceId), messageId)
    },
    sessions: appSessionService,
    runtime: {
      resolveSession: (sessionId) => {
        const { handle } = agentManager.resolveSessionHandle(sessionId)
        return {
          kind: handle.kind,
          initialize: async (config) => {
            if (config.providerId !== 'acp' || handle.kind === 'acp')
              return handle.lifecycle.initialize(config)
            const target = agentManager.resolveBackend(config.modelId)
            if (target.kind !== 'acp')
              throw new Error('ACP compatibility target is not an ACP agent')
            if (sessionData.database.dimSessionBindingsTable.get(sessionId))
              throw new Error('An existing native session cannot be replaced by an ACP client')
            const selection = { ...config, modelId: target.descriptor.id }
            await agentManager
              .resolveSessionHandle(sessionId, target.descriptor.id)
              .handle.lifecycle.initialize(selection)
          },
          isInitialized: () => handle.lifecycle.isInitialized(),
          snapshot: () => handle.snapshot(),
          getGenerationSettings: () => handle.settings.getGenerationSettings(),
          ...(handle.settings.getForkGenerationSettings
            ? { getForkGenerationSettings: () => handle.settings.getForkGenerationSettings!() }
            : {}),
          setPermissionMode: (mode) => handle.settings.setPermissionMode(mode),
          close: () => handle.close()
        }
      }
    },
    transcript: {
      hasMessages: (sessionId) => sessionData.transcript.hasMessages(sessionId),
      forkSessionFromMessage: (sourceSessionId, targetSessionId, targetMessageId) =>
        sessionTranscriptMutations.forkSessionFromMessage(
          sourceSessionId,
          targetSessionId,
          targetMessageId
        )
    },
    skills: {
      setActiveSkills: async (sessionId, activeSkills) => {
        await skillService.setActiveSkills(sessionId, activeSkills)
      }
    },
    assignmentPolicy: sessionAssignmentPolicy,
    workdir: sessionAssignment,
    initialTurn: sessionTurn,
    hasAdmittedOrUnresolvedInput: (sessionId) =>
      sessionData.database.dimInputIntentsTable.hasAdmittedOrUnresolvedInput(sessionId),
    projection: sessionQuery,
    desktop: desktopSessionBinding,
    deletion: sessionDeletion,
    deletionGate: sessionDeletionGate,
    permissions: sessionPermissionPort,
    agentLifecycle
  })
  cliRunService = new CliRunService({
    lifecycle: sessionLifecycle,
    turn: sessionTurn,
    projection: sessionQuery,
    sessions: appSessionService,
    getPendingAssistantMessages: (runId) =>
      sessionData.transcript.getPendingAssistantMessages(runId),
    hasWaitingDescendantInteraction: (runId) =>
      liveDelegationRepository
        .listActiveTurns()
        .some(
          ({ delegation, turn }) =>
            (turn.status === 'waiting_permission' || turn.status === 'waiting_question') &&
            resolveSessionRunId(delegation.parentSessionId) === runId
        ),
    eventHub: typedEventHub,
    log: logger
  })
  sessionHistorySearch = new SessionHistorySearch(sessionData.database, appSessionService)
  agentSessionExportService = new AgentSessionExportService({
    nowledgeMemConnections,
    agentManager: agentManager,
    appSessionService,
    transcript: sessionData.transcript,
    providerSettings: providerSettings,
    settings: dependencies.settingsStore,
    selectDirectory: () => deviceService.selectDirectory()
  })
  sessionTranslation = new SessionTranslation({
    agentManager: agentManager,
    agentSettings,
    providerRuntime: providerRuntime
  })
  const orchestrationCapabilityResolver = new OrchestrationCapabilityResolver({
    sessions: agentToolDependencies.sessions,
    agents: agentSettings
  })
  const liveDelegationSafety = new LiveDelegationSafetyCoordinator({
    sessions: agentToolDependencies.sessions,
    assignmentPolicy: sessionAssignmentPolicy,
    assignment: sessionAssignment,
    permissions: sessionPermissionPort,
    executionSnapshots: dimAgent.settings
  })
  const createLiveDelegationService = (): LiveDelegationService =>
    new LiveDelegationService({
      repository: liveDelegationRepository,
      admission: agentInvocationAdmission,
      deletionGate: sessionDeletionGate,
      safety: liveDelegationSafety,
      consent: liveDelegationConsent,
      sessions: {
        ...agentToolDependencies.sessions,
        ...agentToolDependencies.subagents,
        resolveSubagentExecutionSnapshot: async (input) => {
          const assignment = await sessionAssignmentPolicy.resolveSubagentAssignment(input)
          const isAcp = agentManager.resolveBackend(assignment.agentId).descriptor.kind === 'acp'
          return {
            providerId: assignment.providerId,
            modelId: assignment.modelId,
            toolModeOverride: assignment.toolModeOverride,
            generationSettings: isAcp
              ? null
              : await sanitizeGenerationSettings(
                  providerSettings,
                  promptSettings,
                  assignment.providerId,
                  assignment.modelId,
                  assignment.generationSettings ?? {}
                )
          }
        },
        findDelegationChild: async (parentSessionId, delegationId) => {
          const matches = appSessionService
            .list({ includeSubagents: true, parentSessionId })
            .filter(
              (session) => session.subagentMeta?.liveDelegation?.delegationId === delegationId
            )
          if (matches.length > 1) {
            throw new Error(`Multiple child Sessions share live delegation ${delegationId}.`)
          }
          return matches[0]
            ? await agentToolDependencies.sessions.resolveConversationSessionInfo(matches[0].id)
            : null
        },
        getAssistantStopReason: async (sessionId, messageId) => {
          const [row] = sessionData.database.deepchatMessagesTable.getBySessionAndIds(sessionId, [
            messageId
          ])
          if (row?.role !== 'assistant') return null
          try {
            return readRunStopReason(JSON.parse(row.metadata)) ?? null
          } catch {
            return null
          }
        },
        getAssistantResult: async (sessionId, messageId) => {
          const messages = sessionData.database.deepchatMessagesTable
          const identity = messageId
            ? messages.getAssistantIdentity(messageId)
            : messages.getLatestAssistantIdentity(sessionId)
          if (!identity || identity.session_id !== sessionId) return null

          const resultRows =
            sessionData.database.deepchatAssistantBlocksTable.listResultProjectionByMessageId(
              identity.id
            )
          if (resultRows.length > 0) {
            const answer = projectFinalAssistantAnswer(
              resultRows.map(
                (row): AssistantMessageBlock => ({
                  type: row.block_type,
                  status: row.status,
                  timestamp: row.updated_at,
                  content: row.text_content ?? undefined
                })
              )
            )
            return answer
              ? {
                  messageId: identity.id,
                  answerMarkdown: answer,
                  updatedAt: identity.updated_at
                }
              : null
          }

          const legacyMessage = await sessionQuery.getMessage(identity.id)
          if (!legacyMessage || legacyMessage.sessionId !== sessionId) return null
          try {
            const parsed = JSON.parse(legacyMessage.content) as AssistantMessageBlock[] | string
            const answer = Array.isArray(parsed)
              ? projectFinalAssistantAnswer(parsed)
              : typeof parsed === 'string'
                ? parsed.trim()
                : ''
            return answer
              ? { messageId: identity.id, answerMarkdown: answer, updatedAt: identity.updated_at }
              : null
          } catch {
            const answer = legacyMessage.content.trim()
            return answer
              ? { messageId: identity.id, answerMarkdown: answer, updatedAt: identity.updated_at }
              : null
          }
        }
      },
      observe: emitLiveDelegationObservation,
      observationsEnabled: () => mainLogger.isOutputEnabled(),
      onChanged: (parentSessionId, delegationId) => {
        sessionQuery.notify({ sessionIds: [parentSessionId], reason: 'updated' })
        try {
          publishDeepchatEvent(liveDelegationChangedEvent.name, {
            schemaVersion: 1,
            parentSessionId,
            delegation: liveDelegationService.getSummary(parentSessionId, delegationId)
          })
        } catch (error) {
          logger.warn('[LiveDelegationService] Failed to publish delegation projection', { error })
        }
      }
    })
  liveDelegationService = createLiveDelegationService()
  remoteService = new RemoteService({
    settings: dependencies.settingsStore,
    catalog: {
      getAgentType: (agentId) => agentSettings.getAgentType(agentId),
      listAgents: async () =>
        (await agentSettings.listAgents())
          .filter((agent) => agent.enabled !== false)
          .map((agent) => ({
            agentId: agent.id,
            agentName: agent.name || agent.id,
            agentType: agent.type,
            source: agent.source
          })),
      listModelProviders: async () => {
        const enabledProviders = providerSettings.getEnabledProviders()
        const enabledModelGroups = await providerSettings.getAllEnabledModels()
        const providerNameById = new Map(
          enabledProviders.map((provider) => [provider.id, provider.name])
        )
        return enabledModelGroups
          .filter((group) => providerNameById.has(group.providerId) && group.models.length > 0)
          .map((group) => ({
            providerId: group.providerId,
            providerName: providerNameById.get(group.providerId) ?? group.providerId,
            models: group.models.map((model) => ({
              modelId: model.id,
              modelName: model.name || model.id
            }))
          }))
      }
    },
    workspace: {
      getDefaultProjectPath: () => projectService.getDefaultProjectPath(),
      prepareFile: (filePath, type) => fileService.prepareFile(filePath, type)
    },
    lifecycle: sessionLifecycle,
    turn: {
      sendMessage: (...args) => sessionTurn.sendMessage(...args),
      respondToolInteraction: (...args) => sessionTurn.respondToolInteraction(...args),
      cancelGeneration: (sessionId) => sessionTurn.cancelGeneration(sessionId)
    },
    assignment: sessionAssignment,
    projection: sessionQuery,
    desktop: {
      openSession: (sessionId) => openRemoteSession(sessionId)
    },
    notifications: {
      showNotification: (options) => notificationService.showNotification(options)
    }
  })
  cronJobs = new SchedulerService({
    database: schedulerDatabase,
    agentSettings,
    sessions: appSessionService,
    sessionEvents: sessionRuntimeEvents,
    runSessionStarter: createCronJobRunSessionStarter({
      lifecycle: sessionLifecycle,
      turn: sessionTurn,
      agentCatalog: agentSettings,
      sessions: appSessionService
    }),
    remoteDeliveryPort: remoteService
  })

  desktopSettings.listenForSystemThemeChanges()

  function setupTray() {
    console.info('setupTray', !!trayPresenter)
    trayPresenter.init()
  }

  function scheduleMainStartupTask(
    startupRunId: string,
    task: Omit<Parameters<StartupWorkloadCoordinator['scheduleTask']>[0], 'runId'>,
    errorMessage: string,
    failure: {
      component: MainLogStartupComponent
      category: MainLogStartupComponentFailureCategory
    }
  ): void {
    scheduleObservedStartupTask({
      coordinator: startupWorkloadCoordinator,
      startupRunId,
      task,
      onFailure: (failedStartupRunId, error) => {
        reportMainStartupComponentFailure(failedStartupRunId, failure.component, failure.category)
        reportNativeMainError(errorMessage, error)
      }
    })
  }

  function init(mainRunId: string) {
    if (hasInitialized) {
      console.info('[Startup][Main] Main startup skipped because startup already ran')
      return
    }

    liveDelegationService.start()
    hasInitialized = true

    const providers = providerSettings.getProviders()
    console.info(`[Startup][Main] Main startup begin providers=${providers.length}`)
    scheduleMainStartupTask(
      mainRunId,
      {
        id: 'main:floating-button',
        target: 'main',
        phase: 'deferred',
        resource: 'io',
        labelKey: 'startup.main.floatingButton',
        run: async () => {
          await initializeFloatingButton()
        }
      },
      'Failed to schedule floating button initialization:',
      { component: 'floating_widget', category: 'resource' }
    )

    scheduleMainStartupTask(
      mainRunId,
      {
        id: 'main:skills-sync-scan',
        target: 'main',
        phase: 'background',
        resource: 'cpu',
        labelKey: 'startup.main.skillsSyncScan',
        run: async (taskContext) => {
          await taskContext.yield()
          await initializeSkillSyncScan(taskContext.signal)
        }
      },
      'Failed to schedule SkillSyncService background scan:',
      { component: 'skill_sync', category: 'unknown' }
    )

    scheduleMainStartupTask(
      mainRunId,
      {
        id: 'main:mcp-init',
        target: 'main',
        phase: 'background',
        resource: 'io',
        labelKey: 'startup.main.mcpInit',
        run: async (taskContext) => {
          await taskContext.yield()
          await initializeMcp()
        }
      },
      'Failed to schedule MCP initialization:',
      { component: 'mcp', category: 'unknown' }
    )

    scheduleMainStartupTask(
      mainRunId,
      {
        id: 'main:remote-runtime',
        target: 'main',
        phase: 'background',
        resource: 'io',
        labelKey: 'startup.main.remoteRuntime',
        run: async (taskContext) => {
          await taskContext.yield()
          await initializeRemoteControl()
        }
      },
      'Failed to schedule remote runtime initialization:',
      { component: 'remote_runtime', category: 'unknown' }
    )

    void startupWorkloadCoordinator
      .whenIdle('main', async () => {
        await startupWorkloadCoordinator.scheduleTask({
          id: 'main:provider-warmup-idle',
          target: 'main',
          phase: 'background',
          resource: 'io',
          labelKey: 'startup.main.provider.warmup',
          visibleId: 'main.provider.warmup',
          dedupeKey: 'main.provider.warmup:idle',
          runId: mainRunId,
          run: async (taskContext) => {
            await initializeIdleProviderWarmup(taskContext)
          }
        })
      })
      .catch((error) => {
        if (isStartupWorkloadCancellation(error)) return
        console.error('Failed to schedule idle provider warmup:', error)
      })
  }

  async function initializeFloatingButton() {
    try {
      await floatingButtonPresenter.initialize()
      logger.info('FloatingButtonPresenter initialized successfully')
    } catch (error) {
      reportMainStartupComponentFailure(dependencies.startupRunId, 'floating_widget', 'resource')
      console.error('Failed to initialize FloatingButtonPresenter:', error)
    }
  }

  async function initializeSkills(): Promise<void> {
    if (!skillSettings.isEnabled()) {
      logger.info('SkillService disabled by config')
      return
    }
    await ensureSkillServicesInitialized()
  }

  async function ensureSkillServicesInitialized(): Promise<void> {
    if (appLifecycleState === 'stopping' || appLifecycleState === 'stopped') {
      throw new Error(`Cannot initialize Skill services while app is ${appLifecycleState}`)
    }
    if (!skillInitializationPromise) {
      const initialization = (async () => {
        await initializePlugins()
        await skillService.initialize()
        logger.info('SkillService initialized')
        await skillSyncService.initialize()
      })()
      skillInitializationPromise = initialization
      void initialization.catch(() => {
        if (skillInitializationPromise === initialization) {
          skillInitializationPromise = null
        }
      })
    }
    await skillInitializationPromise
  }

  async function initializePlugins(): Promise<void> {
    if (!pluginInitializationPromise) {
      const initialization = pluginService.initialize()
      pluginInitializationPromise = initialization
      void initialization.catch(() => {
        if (pluginInitializationPromise === initialization) {
          pluginInitializationPromise = null
        }
      })
    }
    try {
      await pluginInitializationPromise
    } catch (error) {
      reportMainStartupComponentFailure(dependencies.startupRunId, 'plugin_host', 'unknown')
      console.error('[PluginHost] Failed to initialize plugins:', error)
    }
  }

  async function initializeSkillSyncScan(signal?: AbortSignal): Promise<void> {
    if (signal?.aborted || appLifecycleState === 'stopping' || appLifecycleState === 'stopped') {
      return
    }
    if (!skillSyncScanPromise) {
      const scan = (async () => {
        try {
          if (!skillSettings.isEnabled() || signal?.aborted) return
          await ensureSkillServicesInitialized()
          if (signal?.aborted) return
          await skillSyncService.scanAndDetectNewDiscoveries()
          logger.info('SkillSyncService background scan completed')
        } catch (error) {
          reportMainStartupComponentFailure(dependencies.startupRunId, 'skill_sync', 'unknown')
          console.error('Failed to run SkillSyncService background scan:', error)
        }
      })()
      skillSyncScanPromise = scan
      void scan.finally(() => {
        if (skillSyncScanPromise === scan) {
          skillSyncScanPromise = null
        }
      })
    }
    await skillSyncScanPromise
  }

  async function initializeMcp() {
    await initializePlugins()

    try {
      await proxyConfig.whenReady()
      await mcpService.initialize()
    } catch (error) {
      reportMainStartupComponentFailure(dependencies.startupRunId, 'mcp', 'unknown')
      console.error('Failed to initialize McpService:', error)
      return
    }
    try {
      await pluginRuntimeSupervisor.reconcileAll()
    } catch (error) {
      reportMainStartupComponentFailure(dependencies.startupRunId, 'plugin_runtime', 'unknown')
      console.error('[PluginHost] Failed to reconcile eager plugin runtimes:', error)
    }

    try {
      refreshDimTools()
      await recoverDimSessions()
      deeplinkService.processPendingMcpInstall()
    } catch (error) {
      reportMainStartupComponentFailure(dependencies.startupRunId, 'mcp_integration', 'unknown')
      console.error('Failed to finish MCP startup integration:', error)
    }
  }

  async function initializeRemoteControl() {
    try {
      await remoteService.initialize()
    } catch (error) {
      reportMainStartupComponentFailure(dependencies.startupRunId, 'remote_runtime', 'unknown')
      console.error('RemoteService.initialize failed:', error)
    }
  }

  async function initializeIdleProviderWarmup(taskContext: StartupWorkloadTaskContext) {
    const enabledProviders = providerSettings
      .getEnabledProviders()
      .map((provider) => provider.id)
      .filter((providerId, index, ids) => ids.indexOf(providerId) === index)

    if (enabledProviders.length === 0) {
      taskContext.reportProgress(1)
      return
    }

    console.info(
      `[Startup][Main] startup.provider.warmup.deferred begin providers=${enabledProviders.length}`
    )

    for (const [index, providerId] of enabledProviders.entries()) {
      if (taskContext.signal.aborted) {
        const error = new Error(`Provider warmup aborted for ${providerId}`)
        error.name = 'AbortError'
        throw error
      }

      const providerModels = providerSettings.getProviderModels(providerId)
      const customModels = providerSettings.getCustomModels(providerId)
      providerSettings.getDbProviderModels(providerId)
      providerSettings.getBatchModelStatus(providerId, [
        ...providerModels.map((model) => model.id),
        ...customModels.map((model) => model.id)
      ])

      taskContext.reportProgress((index + 1) / enabledProviders.length)
      await taskContext.yield()
    }

    console.info(
      `[Startup][Main] startup.provider.warmup.deferred done providers=${enabledProviders.length}`
    )
  }

  async function destroy(): Promise<void> {
    await deferredServiceRunner.dispose()
    await runDestroyStep('agentCliTokenAuthority.clear', () => agentCliTokenAuthority.clear())
    await runDestroyStep('cliServer.stop', () => cliServer.stop())
    await runDestroyStep('automaticSync.close', () => automaticSync!.close())
    await runDestroyStep('syncPeerService.stop', () => syncPeerService.stop())
    await runDestroyStep('syncHostService.stop', () => syncHostService.stop())
    await runDestroyStep('replicaEndpoint.close', () => replicaEndpoint.close())
    await runDestroyStep('syncReplica.close', () => syncReplica?.close())
    await runDestroyStep('tapeInspectorHeadWatcher.close', () => tapeInspectorHeadWatcher.close())
    await runDestroyStep('typedEventHub.close', () => typedEventHub.close())
    await runDestroyStep('cliMutationGuard.clear', () => cliMutationGuard.clear())
    await runDestroyStep('cliAuditLog.close', () => cliAuditLog.close())
    await runDestroyStep('artifactSpool.close', () => artifactSpool.close())
    await runDestroyStep('providerCatalog.unsubscribe', () => unsubscribeProviderDbCatalog())
    await runDestroyStep('liveDelegationService.stop', () => liveDelegationService.stop())
    await runDestroyStep('agentInvocationAdmission.close', () => agentInvocationAdmission.close())
    await runDestroyStep('agentInvocationAdmission.flushObservations', () =>
      agentInvocationAdmission.flushObservations()
    )
    await runDestroyStep('cronJobs.destroy', () => cronJobs.destroy())
    await runDestroyStep('remoteService.destroy', () => remoteService.destroy())
    await runDestroyStep('hookService.stop', () => hookService.stop())
    await runDestroyStep('sessionRuntimes.suspend', () => suspendSessionRuntimes())
    const pendingSkillInitialization = skillInitializationPromise
    if (pendingSkillInitialization) {
      await runDestroyStep('skillInitialization.drain', async () => {
        await pendingSkillInitialization
      })
    }
    const pendingPluginInitialization = pluginInitializationPromise
    if (pendingPluginInitialization) {
      await runDestroyStep('pluginInitialization.drain', async () => {
        await pendingPluginInitialization
      })
    }
    const pendingSkillSyncScan = skillSyncScanPromise
    if (pendingSkillSyncScan) {
      await runDestroyStep('skillSyncScan.drain', async () => {
        await pendingSkillSyncScan
      })
    }
    await runDestroyStep('pluginService.shutdown', () => pluginService.shutdown())
    await runDestroyStep('mcpApps.clear', () => dependencies.mcpAppSandboxRegistry.clear())
    await runDestroyStep('mcpService.shutdown', () => mcpService.shutdown())
    await runDestroyStep('semanticNotificationRouter.dispose', () =>
      semanticNotificationRouter.dispose()
    )
    await runDestroyStep('semanticNotificationTargets.dispose', () =>
      semanticNotificationTargets.dispose()
    )
    await runDestroyStep('semanticNotificationEpisodes.dispose', () =>
      semanticNotificationEpisodes.dispose()
    )
    await runDestroyStep('semanticNotificationDiagnostics.dispose', () =>
      semanticNotificationDiagnostics.dispose()
    )
    await runDestroyStep('computerUsePreviewPresenter.shutdown', () =>
      computerUsePreviewPresenter.shutdown()
    )
    await runDestroyStep('yoBrowserPresenter.shutdown', () => yoBrowserPresenter.shutdown())
    await runDestroyStep('agentPreviewCoordinator.shutdown', () =>
      agentPreviewCoordinator.shutdown()
    )
    await runDestroyStep('floatingButtonPresenter.destroy', () => floatingButtonPresenter.destroy())
    await runDestroyStep('tabPresenter.destroy', () => tabPresenter.destroy())
    await runDestroyStep('windowPresenter.destroyWindows', () => {
      windowPresenter.closeSettingsWindow()
      for (const window of windowPresenter.getAllWindows()) {
        if (!window.isDestroyed()) window.destroy()
      }
    })
    await runDestroyStep('workspaceService.destroy', () => workspaceService.destroy())
    await runDestroyStep('skillSyncService.destroy', () => skillSyncService.destroy())
    await runDestroyStep('skillService.destroy', () => skillService.destroy())
    await runDestroyStep('fileWatcherService.destroy', () => fileWatcherService.destroy())
    await runDestroyStep('backgroundExecSessionManager.shutdown', () =>
      backgroundExecSessionManager.shutdown()
    )
    const memoryIngestionDrain = (() => {
      try {
        return dimMemory.coordinator.drainAndFence().then(
          (outcome) => ({ outcome }) as const,
          (error) => ({ error }) as const
        )
      } catch (error) {
        return Promise.resolve({ error } as const)
      }
    })()
    await runDestroyStep('memoryService.dispose', () => memoryService.dispose())
    let memoryIngestionDrainOutcome: MemoryIngestionDrainOutcome | undefined
    await runDestroyStep('memoryIngestionObserver.drainAndFence', async () => {
      const result = await memoryIngestionDrain
      if ('error' in result) throw result.error
      memoryIngestionDrainOutcome = result.outcome
    })
    if (memoryIngestionDrainOutcome?.timedOut) {
      logger.warn(
        `[Main] Memory ingestion drain timed out with ${memoryIngestionDrainOutcome.pendingSessions.length} pending session(s); late writes remain fenced.`
      )
    }
    await runDestroyStep('knowledgeService.destroy', () => knowledgeService.destroy())
    await runDestroyStep('ocrRuntimeService.close', () => ocrRuntimeService.close())
    await runDestroyStep('dimMcp.stop', () => dimAgent.mcp.stop())
    await runDestroyStep('dimRuntime.stop', () => dimAgent.runtime.stop())
    await runDestroyStep('dimGateway.stop', () => dimGateway.stop())
    await runDestroyStep('providerRuntime.shutdown', () => providerRuntime.shutdown())
    await runDestroyStep('acpRuntime.shutdown', () => acpRuntimeOwner.shutdown())
    await runDestroyStep('mainDatabase.close', () => mainDatabase.close())
    await runDestroyStep('shortcutPresenter.destroy', () => shortcutPresenter.destroy())
    await runDestroyStep('notificationService.clearAllNotifications', () =>
      notificationService.clearAllNotifications()
    )
    await runDestroyStep('trayPresenter.destroy', () => trayPresenter.destroy())
  }

  async function runDestroyStep(stepName: string, step: () => void | Promise<void>): Promise<void> {
    const startedAt = readMonotonicNow()
    logger.info(`[Main] destroy.${stepName} begin`)
    try {
      await step()
      const durationMs = elapsedMonotonicMs(startedAt)
      logger.info(
        durationMs === undefined
          ? `[Main] destroy.${stepName} done`
          : `[Main] destroy.${stepName} done durationMs=${durationMs.toFixed(1)}`
      )
    } catch (error) {
      shutdownStepFailures += 1
      const durationMs = elapsedMonotonicMs(startedAt)
      logger.warn(
        durationMs === undefined
          ? `[Main] destroy.${stepName} failed`
          : `[Main] destroy.${stepName} failed durationMs=${durationMs.toFixed(1)}`,
        error
      )
    }
  }

  function registerRoutes(): void {
    const providerQueryScheduler = createNodeScheduler()
    const providerRoutes = createProviderRoutes({
      providerSettings,
      providerRuntime,
      acpProviderAdminPort,
      providerImportService: new ProviderImportService({
        getProviders: () => providerSettings.getProviders(),
        getDefaultProviders: () => providerSettings.getDefaultProviders(),
        addCustomModel: (providerId, model) => {
          const added = providerSettings.addCustomModel(providerId, model)
          providerRuntime.invalidateProviderCatalogFromSync(providerId)
          return added
        },
        updateProvidersBatch: (batchUpdate) => providerRuntime.updateProvidersBatch(batchUpdate)
      }),
      oauthService,
      scheduler: providerQueryScheduler,
      recordSettingsActivity: (input) => settingsDatabase.recordSettingsActivity(input)
    })
    const toolRoutes = createToolRoutes(toolService)
    const pluginRoutes = createPluginRoutes(pluginService, pluginSettingsWindow)
    const skillRoutes = createSkillRoutes({
      skillService,
      skillSyncService,
      skillSettings,
      ensureInitialized: ensureSkillServicesInitialized,
      assertSessionActiveSkillsMutable: async (conversationId) => {
        const state = await agentManager.snapshotIfHydrated(toAppSessionId(conversationId))
        if (state?.status === 'generating') {
          throw new Error('Cannot change Session Skills while the session is generating.')
        }
      },
      recordSettingsActivity: (input) => settingsDatabase.recordSettingsActivity(input)
    })
    const mcpRoutes = createMcpRoutes({
      mcpService,
      mcpAppHost: (() => {
        if (!mcpService.appHost) {
          throw new Error('MCP Apps host is not configured')
        }
        return mcpService.appHost
      })(),
      isSettingsWindow: (windowId) =>
        windowId != null && windowPresenter.getSettingsWindowId() === windowId,
      recordSettingsActivity: (input) => settingsDatabase.recordSettingsActivity(input)
    })
    const remoteRoutes = createRemoteRoutes(remoteService)
    const schedulerRoutes = createSchedulerRoutes(cronJobs)
    const memoryRoutes = createMemoryRoutes({
      memoryService,
      getAgentType: (agentId) => agentSettings.getAgentType(agentId),
      getTapeInspection: () => sessionData.tapeStore,
      getAuditEntries: () => memoryDatabase.agentMemoryAuditTable,
      listDimViews: (agentId, query) => dimMemory.views.list(agentId, query),
      readDimSources: (id, sources) => dimMemory.evidence.read(id, sources)
    })
    const desktopRoutes = createDesktopRoutes({
      ownsDraftSession: (sessionId, webContentsId) =>
        sessionLifecycle.ownsDraftSession(sessionId, webContentsId),
      windowPresenter,
      shortcutPresenter,
      browserPresenter: yoBrowserPresenter,
      computerUsePreviewPresenter,
      desktopSessionBinding,
      tabPresenter,
      dialogService,
      settings: desktopSettings,
      setFloatingButtonEnabled: (enabled) => floatingButtonPresenter.setEnabled(enabled),
      recordActivity: (input) => {
        void settingsDatabase.recordSettingsActivity(input).catch((error) => {
          console.warn('[SettingsActivity] Failed to record settings activity:', error)
        })
      }
    })
    const fileRoutes = createFileRoutes(fileService)
    const ocrRoutes = createOcrRoutes({ runtime: ocrRuntimeService })
    const toolchainRoutes = createToolchainRoutes({
      service: toolchainService,
      pickPath: () => deviceService.selectFiles({ multiple: false })
    })
    const knowledgeRoutes = createKnowledgeRoutes({
      service: knowledgeService,
      settings: knowledgeSettings,
      applyConfigChange: async () => {
        mcpService.handleConfigChanged()
        await knowledgeService.syncConfigChanges()
      },
      recordActivity: (input) => {
        void settingsDatabase.recordSettingsActivity(input).catch((error) => {
          console.warn('[SettingsActivity] Failed to record settings activity:', error)
        })
      }
    })
    const workspaceRoutes = createWorkspaceRoutes(workspaceService)
    const orchestrationRoutes = createOrchestrationRoutes({
      resolveCapability: (target) =>
        'sessionId' in target
          ? orchestrationCapabilityResolver.resolveSession(target.sessionId)
          : orchestrationCapabilityResolver.resolveDraft(target.agentId),
      getPolicy: (sessionId) => sessionAssignment.getOrchestrationPolicy(sessionId),
      setPolicy: (sessionId, policy) =>
        sessionAssignment.updateOrchestrationPolicy(sessionId, policy),
      liveDelegations: createLivePort(() => liveDelegationService)
    })
    const projectRoutes = createProjectRoutes({
      projectService,
      publishEnvironmentsChanged: (action, environmentPath, version) => {
        publishDeepchatEvent(projectEnvironmentsChangedEvent.name, {
          action,
          path: environmentPath,
          version
        })
      }
    })
    const sessionRoutes = createSessionRoutes({
      lifecycle: sessionLifecycle,
      projection: sessionQuery,
      desktop: desktopSessionBinding,
      turn: sessionTurn,
      assignment: sessionAssignment,
      permission: sessionPermissionPort,
      agentSettings,
      scheduler: createNodeScheduler(),
      historySearch: sessionHistorySearch,
      exportService: agentSessionExportService,
      translation: sessionTranslation,
      usageStats: usageStatsService,
      tapeInspectorHeadWatcher,
      sessionReferences: sessionData.sessionReferences
    })
    const agentRoutes = createAgentRoutes({
      agentSettings,
      recordActivity: (input) => {
        void settingsDatabase.recordSettingsActivity(input).catch((error) => {
          console.warn('[SettingsActivity] Failed to record settings activity:', error)
        })
      },
      reconcileScheduler: async () => {
        await cronJobs.reconcileScheduler('agent-change')
      }
    })
    const promptRoutes = createPromptRoutes({
      settings: promptSettings,
      recordActivity: (input) => {
        void settingsDatabase.recordSettingsActivity(input).catch((error) => {
          console.warn('[SettingsActivity] Failed to record settings activity:', error)
        })
      }
    })
    const acpRoutes = createAcpRoutes({
      auth: acpAuthService,
      owner: acpRuntimeOwner,
      runtime: acpAgentRuntime,
      isMainWindowContext: (caller) =>
        windowPresenter.mainWindow?.webContents.id === caller.webContentsId,
      importHistory: async (sessionId) => {
        const localId = toAppSessionId(sessionId)
        const instance = acpAgentRuntime.getHydrated(localId)
        if (!instance) throw new Error('ACP session is not initialized')
        await instance.runIdleOperation(async () => {
          const session = acpRuntimeOwner.getOrCreate().sessionController.getSession(localId)
          const snapshot =
            session &&
            (await acpRuntimeOwner
              .getOrCreate()
              .sessionController.getExtensions(localId, session.agentId))
          if (!session || !snapshot?.history) throw new Error('Read ACP history before importing')
          sessionData.transcript.importAcpHistory(
            sessionId,
            session.agentId,
            session.sessionId,
            snapshot.history
          )
          publishDeepchatEvent('sessions.messages.changed', {
            sessionId,
            messages: sessionData.transcript.getMessages(sessionId),
            version: Date.now()
          })
          publishDeepchatEvent('sessions.updated', { sessionIds: [sessionId], reason: 'updated' })
        })
      }
    })
    const deviceRoutes = createDeviceRoutes({
      device: deviceService,
      restartApplication,
      resetDataByType: (resetType) => resetApplicationData(resetType)
    })
    const onboardingRoutes = createOnboardingRoutes(dependencies.settingsStore)
    const upgradeRoutes = createUpgradeRoutes({ upgrade: upgradeService, settings: updateSettings })
    const exporterRoutes = createExporterRoutes(exporter)
    const syncRoutes = createSyncRoutes({
      sync: syncService,
      settings: syncSettings,
      importFromSync: (backupFileName, importMode, legacyPassword) =>
        runDatabaseMaintenance((database) =>
          syncService.importFromSync(
            backupFileName,
            importMode ?? ImportMode.INCREMENT,
            database,
            legacyPassword
          )
        ),
      pullLatestBackupFromCloud: (importMode) => pullLatestBackupFromCloud(importMode),
      recordActivity: (input) => {
        void settingsDatabase.recordSettingsActivity(input).catch((error) => {
          console.warn('[SettingsActivity] Failed to record settings activity:', error)
        })
      }
    })
    const syncHostRoutes = createSyncHostRoutes({ host: syncHostService })
    const platformRoutes = createPlatformRoutes({
      proxySettings: dependencies.proxySettings,
      applyProxyMode: (mode) => {
        proxyConfig.setProxyMode(mode as ProxyMode)
        void proxyConfig.resolveProxy().then((resolved) => {
          if (resolved) (providerRuntime as ProviderRuntime).handleProxyResolved()
        })
      },
      applyCustomProxyUrl: (url) => {
        proxyConfig.setCustomProxyUrl(url)
        if (proxyConfig.getProxyMode() === ProxyMode.CUSTOM) void proxyConfig.resolveProxy()
      }
    })
    const hookRoutes = createHookRoutes({ service: hookService })
    const notificationRoutes = createNotificationRoutes({
      rendererReady: async (webContentsId) => {
        const ready = await semanticNotificationTargets.markRendererReady(webContentsId)
        if (ready) {
          await semanticNotificationRouter.availabilityChanged()
        }
        return ready
      },
      acknowledgePresentation: (episodeId, webContentsId) =>
        semanticNotificationRouter.acknowledgePresentation(episodeId, { webContentsId })
    })
    const appSettingsRoutes = createAppSettingsRoutes({
      settings: dependencies.settingsStore,
      agentDefaults,
      privacy: dependencies.privacySettings,
      traceSettings,
      desktopSettings,
      fonts: fontSettings,
      applyContentProtection: (enabled) =>
        (windowPresenter as WindowPresenter).applyContentProtection(enabled),
      logging: loggingService,
      ocr: ocrSettings,
      commandShell: commandShellService,
      publishEvent: publishDeepchatEvent,
      recordActivity: (input) => {
        void settingsDatabase.recordSettingsActivity(input).catch((error) => {
          console.warn('[SettingsActivity] Failed to record settings activity:', error)
        })
      },
      listActivities: (limit) => settingsDatabase.listSettingsActivity(limit)
    })
    const appRoutes = createAppRoutes({
      logging: loggingService,
      rendererPerformance: rendererPerformanceLogService,
      isMainWindowContext: (caller) =>
        windowPresenter.mainWindow?.webContents.id === caller.webContentsId,
      agentSettings,
      projects: projectService,
      databaseSecurity: databaseSecurityService,
      database: mainDatabase,
      startupSession: sessionQuery,
      desktopSession: desktopSessionBinding,
      startup: startupWorkloadCoordinator,
      ensureDefaultWorkspace: () => projectService.ensureDefaultWorkspace(),
      recordActivity: (input) => {
        void settingsDatabase.recordSettingsActivity(input).catch((error) => {
          console.warn('[SettingsActivity] Failed to record settings activity:', error)
        })
      },
      publishSessionsUpdated: (sessionIds) => {
        publishDeepchatEvent(sessionsUpdatedEvent.name, { sessionIds, reason: 'created' })
      },
      splash: dependencies.splash
    })
    const cliRoutes = createCliRoutes({
      appVersion: app.getVersion(),
      getStatus: () => cliServer.getStatus(),
      hasTrustedRenderer: async () =>
        (await semanticNotificationTargets.getExistingTargets()).some(
          (target) => target.kind === 'main'
        )
    })
    const approvalRoutes = createApprovalRoutes({
      resolve: (input, caller) => cliMutationGuard.resolve(input, caller)
    })
    const artifactRoutes = createArtifactRoutes(artifactSpool)
    const cliComputeRoutes = createCliComputeRoutes(cliComputeService)
    const cliProviderModelAdminRoutes = createCliProviderModelAdminRoutes({
      providerSettings,
      providerRuntime,
      scheduler: providerQueryScheduler,
      recordSettingsActivity: (input) => {
        void settingsDatabase.recordSettingsActivity(input).catch((error) => {
          console.warn('[SettingsActivity] Failed to record CLI provider activity:', error)
        })
      }
    })
    const cliSkillRoutes = cliSkillService.createRoutes()
    const cliMcpAdminRoutes = createCliMcpAdminRoutes({
      mcp: mcpService,
      recordSettingsActivity: (input) => {
        void settingsDatabase.recordSettingsActivity(input).catch((error) => {
          console.warn('[SettingsActivity] Failed to record CLI MCP activity:', error)
        })
      },
      log: logger
    })
    const cliRunRoutes = cliRunService.createRoutes()
    routeDispatcher = createRouteDispatcher({
      appDatabaseMaintenance: {
        assertRouteAllowed: (routeName) => assertRouteAllowedDuringDatabaseMaintenance(routeName)
      },
      routeMaps: [
        providerRoutes,
        toolRoutes,
        pluginRoutes,
        skillRoutes,
        mcpRoutes,
        remoteRoutes,
        schedulerRoutes,
        memoryRoutes,
        desktopRoutes,
        fileRoutes,
        ocrRoutes,
        toolchainRoutes,
        knowledgeRoutes,
        workspaceRoutes,
        orchestrationRoutes,
        projectRoutes,
        sessionRoutes,
        agentRoutes,
        promptRoutes,
        acpRoutes,
        createTerminalRoutes({
          terminals: sessionTerminalService,
          isChatWindowContext: (caller) =>
            caller.windowId !== null &&
            windowPresenter.getAllWindows().some((window) => window.id === caller.windowId) &&
            tabPresenter.getWindowType(caller.windowId) === 'chat',
          isViewingSession: (caller, sessionId) =>
            desktopSessionBinding.getActiveId(caller.webContentsId) === sessionId ||
            sessionLifecycle.ownsDraftSession(sessionId, caller.webContentsId)
        }),
        deviceRoutes,
        onboardingRoutes,
        upgradeRoutes,
        exporterRoutes,
        syncRoutes,
        syncHostRoutes,
        createSyncPeerRoutes(syncPeerService),
        platformRoutes,
        hookRoutes,
        notificationRoutes,
        appSettingsRoutes,
        appRoutes,
        approvalRoutes,
        cliRoutes,
        artifactRoutes,
        cliComputeRoutes,
        cliProviderModelAdminRoutes,
        cliSkillRoutes,
        cliMcpAdminRoutes,
        cliRunRoutes
      ],
      settingsWindow: windowPresenter,
      startupWorkloadCoordinator
    })
    const authorizeRendererIpc = createRendererIpcAuthorizer({
      rendererDirectoryUrl: pathToFileURL(path.join(__dirname, '../renderer/')).href,
      developmentServerUrl: app.isPackaged ? undefined : process.env.ELECTRON_RENDERER_URL,
      pluginSettingsWindow
    })
    registerDeepchatRoutes(ipcMain, routeDispatcher, authorizeRendererIpc)
    registerClipboardIpc(ipcMain, authorizeRendererIpc)
  }

  function setupApplicationListeners(): void {
    app.on('accessibility-support-changed', (_event, enabled) => {
      publishDeepchatEvent('appRuntime.accessibilityChanged', { enabled })
    })

    app.on('browser-window-created', (_, window) => {
      optimizer.watchWindowShortcuts(window)
    })

    app.on('activate', () => {
      if (appLifecycleState !== 'running') return
      if (windowPresenter.restoreMainWindowHiddenByClose()) {
        return
      }

      if (windowPresenter.getAllWindows().length === 0) {
        void windowPresenter.createAppWindow({ initialRoute: 'chat' })
      }
    })

    app.on('did-resign-active', () => {
      setTimeout(() => {
        if (app.isHidden()) {
          windowPresenter.clearMainWindowHiddenByClose()
        }
      }, 0)
    })

    app.on('browser-window-focus', () => {
      if (appLifecycleState === 'stopping' || appLifecycleState === 'stopped') return
      shortcutPresenter.registerShortcuts()
      upgradeService.handleAppFocus()
      void semanticNotificationRouter.availabilityChanged().catch((error) => {
        logger.warn('[NotificationRouter] focus reconciliation failed', error)
      })
    })

    app.on('browser-window-blur', () => {
      setTimeout(() => {
        const isAnyWindowFocused = windowPresenter
          .getAllWindows()
          .some((window) => !window.isDestroyed() && window.isFocused())

        if (!isAnyWindowFocused) {
          shortcutPresenter.unregisterShortcuts()
        }
      }, 50)
    })
  }

  async function runAcpRegistryMigration(): Promise<void> {
    const service = new AcpRegistryMigrationService(
      dependencies.settingsStore,
      agentSettings,
      agentDatabase
    )
    try {
      await service.runIfNeeded()
    } catch (error) {
      reportMainStartupComponentFailure(
        dependencies.startupRunId,
        'acp_registry_migration',
        'persistence'
      )
      console.error('Failed to migrate ACP registry references:', error)
    }

    try {
      await service.compensateEnabledRegistryAgentInstalls()
    } catch (error) {
      reportMainStartupComponentFailure(
        dependencies.startupRunId,
        'acp_install_compensation',
        'persistence'
      )
      console.error('Failed to compensate ACP install states:', error)
    }
  }

  function scheduleBackgroundWork(startupRunId: string): void {
    scheduleMainStartupTask(
      startupRunId,
      {
        id: 'main:legacy-import',
        target: 'main',
        phase: 'background',
        resource: 'io',
        labelKey: 'startup.main.legacyImport',
        run: async () => legacyChatImportService.start(false)
      },
      'Failed to start legacy import task:',
      { component: 'legacy_import', category: 'persistence' }
    )

    scheduleMainStartupTask(
      startupRunId,
      {
        id: 'main:usage-stats-backfill',
        target: 'main',
        phase: 'background',
        resource: 'io',
        labelKey: 'startup.main.usageStatsBackfill',
        run: async (taskContext) => usageStatsService.startBackfill(taskContext)
      },
      'Failed to start usage stats backfill:',
      { component: 'usage_stats_backfill', category: 'persistence' }
    )

    scheduleMainStartupTask(
      startupRunId,
      {
        id: 'main:sqlite-mainline-normalization',
        target: 'main',
        phase: 'background',
        resource: 'io',
        labelKey: 'startup.main.sqliteMainlineNormalization',
        run: async (taskContext) =>
          runMainlineNormalizationMigration(
            { sqlitePresenter: sessionDataMigrationSQLite },
            taskContext
          )
      },
      'Failed to start normalization backfill:',
      { component: 'sqlite_mainline_normalization', category: 'persistence' }
    )

    scheduleMainStartupTask(
      startupRunId,
      {
        id: 'main:disabled-agent-tool-capability-cleanup',
        target: 'main',
        phase: 'background',
        resource: 'io',
        labelKey: 'startup.main.disabledSearchToolCleanup',
        run: async (taskContext) =>
          runDisabledAgentToolCapabilityCleanupMigration(
            {
              sqlitePresenter: sessionDataMigrationSQLite,
              agentSettings
            },
            taskContext
          )
      },
      'Failed to start disabled agent tool capability cleanup:',
      { component: 'disabled_agent_tool_capability_cleanup', category: 'persistence' }
    )

    scheduleMainStartupTask(
      startupRunId,
      {
        id: 'main:toolchain-gc',
        target: 'main',
        phase: 'background',
        resource: 'io',
        labelKey: 'startup.main.toolchainGc',
        run: async (taskContext) => {
          await taskContext.yield()
          toolchainService.gcUnreachableTrees()
        }
      },
      'Failed to collect unused toolchain trees:',
      { component: 'toolchain_gc', category: 'resource' }
    )
  }

  function scheduleDeferredServiceStartup(): void {
    deferredServiceRunner.schedule([
      async () => {
        try {
          await artifactSpool.initialize()
          await cliServer.start()
        } catch (error) {
          reportMainStartupComponentFailure(dependencies.startupRunId, 'cli_control', 'unknown')
          logger.error('[CLI] Failed to start local control server', error)
          return
        }
        if (!cliServer.getStatus().running) return
        try {
          await cliLauncherService.ensureInstalled()
        } catch (error) {
          reportMainStartupComponentFailure(dependencies.startupRunId, 'cli_launcher', 'unknown')
          logger.warn('[CLI] Failed to install or refresh the command launcher', error)
        }
      },
      async () => {
        try {
          await syncHostService.startIfEnabled()
        } catch (error) {
          reportMainStartupComponentFailure(dependencies.startupRunId, 'sync_host', 'unknown')
          logger.error('[SyncHost] Failed to start host mode', error)
        }
        try {
          await automaticSync?.start()
        } catch (error) {
          logger.error('[SyncReplica] Failed to start automatic sync', error)
        }
      }
    ])
  }

  const shutdownCoordinator = new MainShutdownCoordinator(
    async () => {
      shutdownStepFailures = 0
      appLifecycleState = 'stopping'
      windowPresenter.setApplicationQuitting(true)
      startupWorkloadCoordinator.cancelTarget('main')
      await runDestroyStep('acpAuth.shutdown', () => acpAuthService.shutdown())
      await runDestroyStep('terminal.shutdown', () => sessionTerminalService.shutdown())
      try {
        await destroy()
      } finally {
        unsubscribeStartupWorkload()
        appLifecycleState = 'stopped'
      }
      return shutdownStepFailures === 0 ? 'completed' : 'failed'
    },
    {
      started: (reason) => mainLogger.emit('app.shutdown.started', { reason }),
      terminal: (observation) => {
        if (observation.outcome === 'completed') {
          mainLogger.emit('app.shutdown.terminal', {
            outcome: 'completed',
            ...(observation.durationMs === undefined ? {} : { durationMs: observation.durationMs })
          })
          return
        }
        mainLogger.emit('app.shutdown.terminal', {
          outcome: 'failed',
          ...(observation.durationMs === undefined ? {} : { durationMs: observation.durationMs }),
          error: { category: 'unknown' }
        })
      },
      actionFailed: (observation) => {
        mainLogger.emit('app.shutdown.action.failed', {
          reason: observation.reason,
          ...(observation.durationMs === undefined ? {} : { durationMs: observation.durationMs }),
          error: classifyMainLogError(observation.error)
        })
      }
    }
  )

  function stop(reason: MainLogShutdownReason): Promise<MainShutdownActionClaim | undefined> {
    return shutdownCoordinator.request(reason)
  }

  function stopForCleanup(): Promise<void> {
    return shutdownCoordinator.cleanup()
  }

  function assertRouteAllowedDuringDatabaseMaintenance(routeName: string): void {
    if (appLifecycleState === 'stopping' || appLifecycleState === 'stopped') {
      throw new Error(`App lifecycle is ${appLifecycleState}`)
    }
    if (databaseMaintenanceState === 'running') return
    if (routeName === 'sync.startBackup') throw new Error('sync.tunnel.error.busy')
    if (
      routeName.startsWith('chat.') ||
      routeName.startsWith('sessions.') ||
      routeName.startsWith('memory.') ||
      routeName.startsWith('orchestration.') ||
      routeName.startsWith('remoteControl.') ||
      routeName.startsWith('cronJobs.')
    ) {
      throw new Error(`App database maintenance is ${databaseMaintenanceState}`)
    }
  }

  async function runDatabaseMaintenance<T>(
    operation: (database: ApplicationDatabaseMaintenancePort) => Promise<T>
  ): Promise<T> {
    if (databaseMaintenanceState !== 'running') {
      throw new Error(`App database maintenance is ${databaseMaintenanceState}`)
    }
    if (syncService.isBackupInProgress()) throw new Error('sync.tunnel.error.busy')
    databaseMaintenanceState = 'maintenance'
    await deferredServiceRunner.pause()
    replicaEndpoint.stop()
    await automaticSync?.pause()
    startupWorkloadCoordinator.cancelTarget('main')
    memoryService.stopBackgroundMaintenance()

    let operationResult: T | undefined
    let operationError: unknown
    try {
      await liveDelegationService.stop()
      await cronJobs.stop()
      await remoteService.destroy()
      await hookService.stop()
      const drain = await dimMemory.coordinator.drainAndFence()
      if (drain.timedOut) {
        throw new Error(
          `Memory ingestion did not drain for sessions: ${drain.pendingSessions.join(', ')}`
        )
      }
      const pendingMaintenanceAgents = await memoryService.drainBackgroundMaintenance()
      if (pendingMaintenanceAgents.length > 0) {
        throw new Error(
          `Memory maintenance did not drain for agents: ${pendingMaintenanceAgents.join(', ')}`
        )
      }
      await suspendSessionRuntimes()
      await dimHost.withStopped(async () => {
        try {
          try {
            await NativeReplicaRecovery.recover(app.getPath('userData'), mainDatabase.getDatabase())
          } catch (error) {
            throw new DimProfileRecoveryError(app.getPath('userData'), error)
          }
          operationResult = await operation({
            getDatabasePath: () => mainDatabase.getDatabasePath(),
            checkpointAndClose: () => {
              const database = mainDatabase.getDatabase()
              if (database.open) {
                database.pragma('wal_checkpoint(TRUNCATE)')
              }
              mainDatabase.close()
            },
            close: () => mainDatabase.close(),
            reopen: () => reopenApplicationDatabase(),
            reopenWithPassword: (password) => {
              mainDatabase.reopenWithPassword(password)
            },
            isOpen: () => mainDatabase.getDatabase().open,
            importLegacyChatDb: (sourceDbPath, mode) =>
              legacyChatImportService.importFromSourceDb(sourceDbPath, mode)
          })
        } finally {
          if (!mainDatabase.getDatabase().open) reopenApplicationDatabase()
        }
      })
    } catch (error) {
      operationError = error
    }

    if (operationError instanceof DimProfileRecoveryError) {
      databaseMaintenanceState = 'failed'
      dimHost.requireProfileRecovery(operationError)
      await stopForCleanup()
      throw operationError
    }
    try {
      if (!mainDatabase.getDatabase().open) {
        reopenApplicationDatabase()
      }
      dimMemory.coordinator.resumeIngestion()
      memoryService.startBackgroundMaintenance()
      hookService.start()
      cronJobs.start()
      await remoteService.initialize()
      liveDelegationService = createLiveDelegationService()
      liveDelegationService.start()
      const startupRunId = startupWorkloadCoordinator.createRun('main')
      scheduleBackgroundWork(startupRunId)
      databaseMaintenanceState = 'running'
      deferredServiceRunner.resume()
      await recoverDimSessions()
      syncReplica?.wake()
      await automaticSync?.start()
    } catch (error) {
      databaseMaintenanceState = 'failed'
      await stopForCleanup()
      throw error
    }

    if (operationError) throw operationError
    return operationResult as T
  }

  function reopenApplicationDatabase(): void {
    mainDatabase.reopen()
  }

  function refreshDimTools(): void {
    if (!dimAgent || databaseMaintenanceState !== 'running') return
    for (const session of appSessionService.list({ includeSubagents: true })) {
      const binding = sessionData.database.dimSessionBindingsTable.get(session.id)
      if (!binding) continue
      void dimAgent.mcp
        .refresh(binding)
        .then(async () => {
          await (
            await dimHost.start()
          ).call('session.deepchat_tools.refresh', {
            sessionId: binding.dimSessionId,
            branchId: binding.branchId
          })
        })
        .catch((error) =>
          logger.warn('[dim] Product tools refresh failed', { sessionId: session.id, error })
        )
    }
  }

  async function recoverDimSessions(): Promise<void> {
    for (const session of appSessionService.list({ includeSubagents: true })) {
      if (databaseMaintenanceState !== 'running' || appLifecycleState !== 'running') return
      const binding = sessionData.database.dimSessionBindingsTable.get(session.id)
      if (!binding || agentRepository.getAgentType(session.agentId) !== 'deepchat') continue
      try {
        await dimAgent.runtime.open(session.id)
        await dimAgent.mcp.refresh(binding)
        await (
          await dimHost.start()
        ).call('session.deepchat_tools.refresh', {
          sessionId: binding.dimSessionId,
          branchId: binding.branchId
        })
      } catch (error) {
        logger.warn('[dim] Native session recovery failed', { sessionId: session.id, error })
      }
    }
  }

  async function suspendSessionRuntimes(): Promise<void> {
    const results = await Promise.allSettled(
      appSessionService.list({ includeSubagents: true }).map(async (session) => {
        const sessionId = toAppSessionId(session.id)
        await Promise.all([
          dimAgent.backend.cleanupSession(sessionId),
          acpAgentRuntime.cleanupSession(sessionId)
        ])
      })
    )
    const failure = results.find(
      (result): result is PromiseRejectedResult => result.status === 'rejected'
    )
    if (failure) throw failure.reason
  }

  async function pullLatestBackupFromCloud(
    importMode: 'increment' | 'overwrite' = ImportMode.INCREMENT
  ) {
    const download = await syncService.downloadLatestBackupFromCloud()
    if (!download.success || !download.fileName) return download
    const backupFileName = download.fileName
    const result = await runDatabaseMaintenance((database) =>
      syncService.importFromSync(backupFileName, importMode, database)
    )
    return { ...result, fileName: backupFileName }
  }

  async function resetApplicationData(
    resetType: 'chat' | 'knowledge' | 'config' | 'all'
  ): Promise<void> {
    const locale = resetType === 'config' ? desktopSettings.getLanguage() : undefined
    await coordinateApplicationDataReset(resetType, {
      cliLauncher: cliLauncherService,
      logger,
      stop: () => stop('data_reset'),
      resetDataByType: async (type) => {
        if (type === 'chat' || type === 'all') await dimHost.stop()
        await deviceService.resetDataByType(type, locale)
      }
    })
  }

  async function restartApplication(): Promise<void> {
    const actionClaim = await stop('restart')
    if (!actionClaim) throw new Error('Application shutdown is already owned')
    await actionClaim.run(() => deviceService.restartApp())
  }

  async function openRemoteSession(sessionId: string): Promise<boolean> {
    const chatWindows = windowPresenter
      .getAllWindows()
      .filter((window) => tabPresenter.getWindowType(window.id) === 'chat')
    const focusedWindow = windowPresenter.getFocusedWindow()
    const targetWindow =
      focusedWindow && chatWindows.some((window) => window.id === focusedWindow.id)
        ? focusedWindow
        : chatWindows[0]

    if (targetWindow) {
      await desktopSessionBinding.activate(targetWindow.webContents.id, sessionId)
      windowPresenter.show(targetWindow.id, true)
      return true
    }

    const createdWindowId = await windowPresenter.createAppWindow({ initialRoute: 'chat' })
    const createdWindow = windowPresenter
      .getAllWindows()
      .find((window) => window.id === createdWindowId)
    if (!createdWindow) return false

    await desktopSessionBinding.activate(createdWindow.webContents.id, sessionId)
    windowPresenter.show(createdWindow.id, true)
    return true
  }

  const control: MainProcessControl = {
    focusPrimaryWindow: () => {
      const targetWindow = windowPresenter.getAllWindows()[0]
      if (!targetWindow || targetWindow.isDestroyed()) {
        return
      }

      if (targetWindow.isMinimized()) {
        targetWindow.restore()
      }
      targetWindow.show()
      targetWindow.focus()
      activateAppOnMac()
    },
    handleDeepLink: async (url) => await deeplinkService.handleDeepLink(url),
    clearPermissionCaches: () => {
      commandPermissionService.clearAll()
      filePermissionService.clearAll()
      settingsPermissionService.clearAll()
      approvalBroker.clear()
      dependencies.mcpAppSandboxRegistry.clear()
    },
    confirmShutdown: async () => await knowledgeService.confirmShutdown(),
    cancelShutdown: () => windowPresenter.setApplicationQuitting(false),
    hasMainWindows: () => windowPresenter.getAllWindows().length > 0,
    stop,
    stopForCleanup
  }

  dependencies.bindControl(control)
  try {
    await automaticSync?.loadPreferences()
  } catch (error) {
    logger.error('[SyncReplica] Failed to load automatic sync preferences', error)
  }
  try {
    await commandShellService.migrateWindowsShell()
  } catch (error) {
    logger.warn('[CommandShell] Failed to migrate Windows shell preference', error)
  }
  registerRoutes()
  deeplinkService.init()
  setupApplicationListeners()
  await runAcpRegistryMigration()
  await runBuiltinMcpAllowlistCompatibilityMigration({
    sqlitePresenter: sessionDataMigrationSQLite,
    agentSettings
  })
  await runHtmlRenderSessionToolsSeedMigration({
    sqlitePresenter: sessionDataMigrationSQLite,
    agentSettings,
    untracked: (write) => syncReplica!.untracked(write)
  })
  await initializeSkills()
  await agentSettings.retryPendingDeletedAgentSkillCleanup()

  if (windowPresenter.getAllWindows().length === 0) {
    const windowId = await windowPresenter.createAppWindow({ initialRoute: 'chat' })
    if (!windowId) {
      throw new Error('Failed to create initial app window')
    }
  }

  shortcutPresenter.registerShortcuts()
  setupTray()
  cronJobs.start()
  memoryService.startBackgroundMaintenance()
  appLifecycleState = 'running'
  try {
    await syncHostService.initialize()
  } catch (error) {
    logger.warn('[SyncHost] Failed to initialize host state before deferred start', error)
  }
  scheduleDeferredServiceStartup()
  init(dependencies.startupRunId)
  scheduleBackgroundWork(dependencies.startupRunId)
  return control
}

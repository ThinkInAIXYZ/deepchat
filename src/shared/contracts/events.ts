import {
  acpElicitationChangedEvent,
  acpExtensionsChangedEvent
} from './events/acp-extensions.events'
export * from './events/acp-extensions.events'
import type { EventContract, EventContractPayload } from './common'
import { acpAuthOutputEvent, acpAuthStateChangedEvent } from './events/acp-auth.events'
import { terminalExitEvent, terminalOutputEvent } from './events/terminal.events'
import { approvalClosedEvent, approvalRequestedEvent } from './events/approvals.events'
import {
  appRuntimeAccessibilityChangedEvent,
  appRuntimeGuidedOnboardingResumeRequestedEvent,
  appRuntimeGuidedOnboardingStartRequestedEvent,
  appRuntimeMcpInstallRequestedEvent,
  appRuntimeShortcutRequestedEvent,
  appRuntimeStartDeeplinkRequestedEvent,
  appRuntimeSystemNotificationClickedEvent,
  appRuntimeWindowBlurredEvent,
  appRuntimeWindowFocusedEvent
} from './events/app-runtime.events'
import {
  browserActivityChangedEvent,
  browserOpenRequestedEvent,
  browserPreviewActionEvent,
  browserPreviewFrameEvent,
  browserPreviewSurfaceChangedEvent,
  browserStatusChangedEvent
} from './events/browser.events'
import {
  computerUsePreviewFrameEvent,
  computerUsePreviewSurfaceChangedEvent
} from './events/computerUse.events'
import {
  chatStreamActivityEvent,
  chatStreamCompletedEvent,
  chatStreamFailedEvent,
  chatStreamUpdatedEvent
} from './events/chat.events'
import {
  contextMenuAskAiRequestedEvent,
  contextMenuTranslateRequestedEvent
} from './events/context-menu.events'
import { dialogRequestedEvent } from './events/dialog.events'
import {
  knowledgeChangedEvent,
  knowledgeFileProgressEvent,
  knowledgeFileUpdatedEvent
} from './events/knowledge.events'
import { memoryUpdatedEvent } from './events/memory.events'
import {
  configCustomPromptsChangedEvent,
  configAgentsChangedEvent,
  configDefaultProjectPathChangedEvent,
  configFloatingButtonChangedEvent,
  configLanguageChangedEvent,
  configShortcutKeysChangedEvent,
  configSyncSettingsChangedEvent,
  configSystemPromptsChangedEvent,
  configSystemThemeChangedEvent,
  configThemeChangedEvent
} from './events/config.events'
import {
  mcpAppConsentRequestEvent,
  mcpConfigChangedEvent,
  mcpElicitationCancelledEvent,
  mcpElicitationDecisionEvent,
  mcpElicitationRequestEvent,
  mcpEnterpriseAuthChangedEvent,
  mcpSamplingCancelledEvent,
  mcpSamplingDecisionEvent,
  mcpSamplingRequestEvent,
  mcpServerAuthChangedEvent,
  mcpServerStartedEvent,
  mcpServerStatusChangedEvent,
  mcpServerStoppedEvent,
  mcpToolCallResultEvent
} from './events/mcp.events'
import {
  modelsChangedEvent,
  modelsConfigChangedEvent,
  modelsStatusChangedEvent,
  modelBatchStatusChangedEvent
} from './events/models.events'
import { semanticNotificationEvent } from './events/notification.events'
import {
  oauthChatGPTStatusChangedEvent,
  oauthXaiGrokStatusChangedEvent
} from './events/oauth.events'
import { providersOllamaPullProgressEvent } from './events/misc.providers.events'
import { projectEnvironmentsChangedEvent } from './events/project.events'
import {
  providersAcpDebugEvent,
  providersCatalogChangedEvent,
  providersChangedEvent,
  providersRateLimitConfigUpdatedEvent,
  providersRateLimitRequestExecutedEvent,
  providersRateLimitRequestQueuedEvent
} from './events/providers.events'
import {
  settingsCheckForUpdatesRequestedEvent,
  settingsChangedEvent,
  settingsCommandShellChangedEvent,
  settingsNavigateRequestedEvent,
  settingsProviderInstallRequestedEvent
} from './events/settings.events'
import { startupWorkloadChangedEvent } from './events/startup.events'
import {
  toolchainsChangedEvent,
  toolchainsMissingEvent,
  toolchainsProgressEvent
} from './events/toolchains.events'
import {
  sessionsAcpCommandsReadyEvent,
  sessionsAcpConfigOptionsReadyEvent,
  sessionsAcpModesReadyEvent,
  sessionsCompactionChangedEvent,
  sessionsMessagesChangedEvent,
  sessionsPendingInputsChangedEvent,
  sessionsStatusChangedEvent,
  sessionsTapeInspectorHeadChangedEvent,
  sessionsUpdatedEvent
} from './events/sessions.events'
import { skillsCatalogChangedEvent, skillsSessionChangedEvent } from './events/skills.events'
import {
  skillSyncDiscoveriesChangedEvent,
  skillSyncScanCompletedEvent,
  skillSyncScanStartedEvent
} from './events/skillSync.events'
import {
  syncDeviceChangedEvent,
  syncBackupCompletedEvent,
  syncBackupErrorEvent,
  syncBackupStartedEvent,
  syncBackupStatusChangedEvent,
  syncImportCompletedEvent,
  syncImportErrorEvent,
  syncImportStartedEvent
} from './events/sync.events'
import {
  upgradeErrorEvent,
  upgradeProgressEvent,
  upgradeStatusChangedEvent,
  upgradeWillRestartEvent
} from './events/upgrade.events'
import { windowStateChangedEvent } from './events/window.events'
import {
  workspaceInvalidatedEvent,
  workspaceWatchStatusChangedEvent
} from './events/workspace.events'
import { liveDelegationChangedEvent } from './events/orchestration.events'
import {
  runsCancelRequestedEvent,
  runsCreatedEvent,
  runsSnapshotEvent,
  runsTurnAcceptedEvent,
  runsTurnFailedEvent
} from './events/runs.events'

export * from './events/browser.events'
export * from './events/computerUse.events'
export * from './events/acp-auth.events'
export * from './events/terminal.events'
export * from './events/approvals.events'
export * from './events/app-runtime.events'
export * from './events/chat.events'
export * from './events/config.events'
export * from './events/context-menu.events'
export * from './events/dialog.events'
export * from './events/knowledge.events'
export * from './events/memory.events'
export * from './events/mcp.events'
export * from './events/misc.providers.events'
export * from './events/project.events'
export * from './events/models.events'
export * from './events/notification.events'
export * from './events/oauth.events'
export * from './events/orchestration.events'
export * from './events/providers.events'
export * from './events/runs.events'
export * from './events/settings.events'
export * from './events/startup.events'
export * from './events/sessions.events'
export * from './events/skills.events'
export * from './events/skillSync.events'
export * from './events/sync.events'
export * from './events/toolchains.events'
export * from './events/upgrade.events'
export * from './events/window.events'
export * from './events/workspace.events'

export const DEEPCHAT_EVENT_CATALOG = {
  [approvalRequestedEvent.name]: approvalRequestedEvent,
  [approvalClosedEvent.name]: approvalClosedEvent,
  [windowStateChangedEvent.name]: windowStateChangedEvent,
  [workspaceInvalidatedEvent.name]: workspaceInvalidatedEvent,
  [workspaceWatchStatusChangedEvent.name]: workspaceWatchStatusChangedEvent,
  [liveDelegationChangedEvent.name]: liveDelegationChangedEvent,
  [browserActivityChangedEvent.name]: browserActivityChangedEvent,
  [browserPreviewActionEvent.name]: browserPreviewActionEvent,
  [browserPreviewFrameEvent.name]: browserPreviewFrameEvent,
  [browserPreviewSurfaceChangedEvent.name]: browserPreviewSurfaceChangedEvent,
  [computerUsePreviewFrameEvent.name]: computerUsePreviewFrameEvent,
  [computerUsePreviewSurfaceChangedEvent.name]: computerUsePreviewSurfaceChangedEvent,
  [browserOpenRequestedEvent.name]: browserOpenRequestedEvent,
  [browserStatusChangedEvent.name]: browserStatusChangedEvent,
  [settingsChangedEvent.name]: settingsChangedEvent,
  [settingsCommandShellChangedEvent.name]: settingsCommandShellChangedEvent,
  [settingsNavigateRequestedEvent.name]: settingsNavigateRequestedEvent,
  [settingsProviderInstallRequestedEvent.name]: settingsProviderInstallRequestedEvent,
  [settingsCheckForUpdatesRequestedEvent.name]: settingsCheckForUpdatesRequestedEvent,
  [semanticNotificationEvent.name]: semanticNotificationEvent,
  [acpExtensionsChangedEvent.name]: acpExtensionsChangedEvent,
  [acpElicitationChangedEvent.name]: acpElicitationChangedEvent,
  [acpAuthOutputEvent.name]: acpAuthOutputEvent,
  [acpAuthStateChangedEvent.name]: acpAuthStateChangedEvent,
  [terminalOutputEvent.name]: terminalOutputEvent,
  [terminalExitEvent.name]: terminalExitEvent,
  [appRuntimeStartDeeplinkRequestedEvent.name]: appRuntimeStartDeeplinkRequestedEvent,
  [appRuntimeMcpInstallRequestedEvent.name]: appRuntimeMcpInstallRequestedEvent,
  [appRuntimeGuidedOnboardingStartRequestedEvent.name]:
    appRuntimeGuidedOnboardingStartRequestedEvent,
  [appRuntimeGuidedOnboardingResumeRequestedEvent.name]:
    appRuntimeGuidedOnboardingResumeRequestedEvent,
  [appRuntimeAccessibilityChangedEvent.name]: appRuntimeAccessibilityChangedEvent,
  [appRuntimeWindowFocusedEvent.name]: appRuntimeWindowFocusedEvent,
  [appRuntimeWindowBlurredEvent.name]: appRuntimeWindowBlurredEvent,
  [appRuntimeShortcutRequestedEvent.name]: appRuntimeShortcutRequestedEvent,
  [appRuntimeSystemNotificationClickedEvent.name]: appRuntimeSystemNotificationClickedEvent,
  [startupWorkloadChangedEvent.name]: startupWorkloadChangedEvent,
  [sessionsUpdatedEvent.name]: sessionsUpdatedEvent,
  [sessionsStatusChangedEvent.name]: sessionsStatusChangedEvent,
  [sessionsCompactionChangedEvent.name]: sessionsCompactionChangedEvent,
  [sessionsMessagesChangedEvent.name]: sessionsMessagesChangedEvent,
  [sessionsPendingInputsChangedEvent.name]: sessionsPendingInputsChangedEvent,
  [sessionsTapeInspectorHeadChangedEvent.name]: sessionsTapeInspectorHeadChangedEvent,
  [sessionsAcpModesReadyEvent.name]: sessionsAcpModesReadyEvent,
  [sessionsAcpCommandsReadyEvent.name]: sessionsAcpCommandsReadyEvent,
  [sessionsAcpConfigOptionsReadyEvent.name]: sessionsAcpConfigOptionsReadyEvent,
  [runsCreatedEvent.name]: runsCreatedEvent,
  [runsTurnAcceptedEvent.name]: runsTurnAcceptedEvent,
  [runsTurnFailedEvent.name]: runsTurnFailedEvent,
  [runsCancelRequestedEvent.name]: runsCancelRequestedEvent,
  [runsSnapshotEvent.name]: runsSnapshotEvent,
  [configLanguageChangedEvent.name]: configLanguageChangedEvent,
  [configThemeChangedEvent.name]: configThemeChangedEvent,
  [configSystemThemeChangedEvent.name]: configSystemThemeChangedEvent,
  [configFloatingButtonChangedEvent.name]: configFloatingButtonChangedEvent,
  [configSyncSettingsChangedEvent.name]: configSyncSettingsChangedEvent,
  [configDefaultProjectPathChangedEvent.name]: configDefaultProjectPathChangedEvent,
  [configAgentsChangedEvent.name]: configAgentsChangedEvent,
  [configShortcutKeysChangedEvent.name]: configShortcutKeysChangedEvent,
  [configSystemPromptsChangedEvent.name]: configSystemPromptsChangedEvent,
  [configCustomPromptsChangedEvent.name]: configCustomPromptsChangedEvent,
  [providersChangedEvent.name]: providersChangedEvent,
  [providersCatalogChangedEvent.name]: providersCatalogChangedEvent,
  [oauthChatGPTStatusChangedEvent.name]: oauthChatGPTStatusChangedEvent,
  [oauthXaiGrokStatusChangedEvent.name]: oauthXaiGrokStatusChangedEvent,
  [projectEnvironmentsChangedEvent.name]: projectEnvironmentsChangedEvent,
  [providersRateLimitConfigUpdatedEvent.name]: providersRateLimitConfigUpdatedEvent,
  [providersRateLimitRequestQueuedEvent.name]: providersRateLimitRequestQueuedEvent,
  [providersRateLimitRequestExecutedEvent.name]: providersRateLimitRequestExecutedEvent,
  [providersAcpDebugEvent.name]: providersAcpDebugEvent,
  [providersOllamaPullProgressEvent.name]: providersOllamaPullProgressEvent,
  [knowledgeChangedEvent.name]: knowledgeChangedEvent,
  [knowledgeFileUpdatedEvent.name]: knowledgeFileUpdatedEvent,
  [knowledgeFileProgressEvent.name]: knowledgeFileProgressEvent,
  [memoryUpdatedEvent.name]: memoryUpdatedEvent,
  [modelsChangedEvent.name]: modelsChangedEvent,
  [modelsStatusChangedEvent.name]: modelsStatusChangedEvent,
  [modelBatchStatusChangedEvent.name]: modelBatchStatusChangedEvent,
  [modelsConfigChangedEvent.name]: modelsConfigChangedEvent,
  [chatStreamUpdatedEvent.name]: chatStreamUpdatedEvent,
  [chatStreamCompletedEvent.name]: chatStreamCompletedEvent,
  [chatStreamFailedEvent.name]: chatStreamFailedEvent,
  [chatStreamActivityEvent.name]: chatStreamActivityEvent,
  [contextMenuTranslateRequestedEvent.name]: contextMenuTranslateRequestedEvent,
  [contextMenuAskAiRequestedEvent.name]: contextMenuAskAiRequestedEvent,
  [skillsCatalogChangedEvent.name]: skillsCatalogChangedEvent,
  [skillsSessionChangedEvent.name]: skillsSessionChangedEvent,
  [skillSyncDiscoveriesChangedEvent.name]: skillSyncDiscoveriesChangedEvent,
  [skillSyncScanStartedEvent.name]: skillSyncScanStartedEvent,
  [skillSyncScanCompletedEvent.name]: skillSyncScanCompletedEvent,
  [mcpServerStartedEvent.name]: mcpServerStartedEvent,
  [mcpServerStoppedEvent.name]: mcpServerStoppedEvent,
  [mcpConfigChangedEvent.name]: mcpConfigChangedEvent,
  [mcpServerStatusChangedEvent.name]: mcpServerStatusChangedEvent,
  [mcpServerAuthChangedEvent.name]: mcpServerAuthChangedEvent,
  [mcpEnterpriseAuthChangedEvent.name]: mcpEnterpriseAuthChangedEvent,
  [mcpToolCallResultEvent.name]: mcpToolCallResultEvent,
  [mcpSamplingRequestEvent.name]: mcpSamplingRequestEvent,
  [mcpSamplingDecisionEvent.name]: mcpSamplingDecisionEvent,
  [mcpSamplingCancelledEvent.name]: mcpSamplingCancelledEvent,
  [mcpElicitationRequestEvent.name]: mcpElicitationRequestEvent,
  [mcpElicitationDecisionEvent.name]: mcpElicitationDecisionEvent,
  [mcpElicitationCancelledEvent.name]: mcpElicitationCancelledEvent,
  [mcpAppConsentRequestEvent.name]: mcpAppConsentRequestEvent,
  [syncDeviceChangedEvent.name]: syncDeviceChangedEvent,
  [syncBackupStartedEvent.name]: syncBackupStartedEvent,
  [syncBackupCompletedEvent.name]: syncBackupCompletedEvent,
  [syncBackupErrorEvent.name]: syncBackupErrorEvent,
  [syncBackupStatusChangedEvent.name]: syncBackupStatusChangedEvent,
  [syncImportStartedEvent.name]: syncImportStartedEvent,
  [syncImportCompletedEvent.name]: syncImportCompletedEvent,
  [syncImportErrorEvent.name]: syncImportErrorEvent,
  [upgradeStatusChangedEvent.name]: upgradeStatusChangedEvent,
  [upgradeProgressEvent.name]: upgradeProgressEvent,
  [upgradeWillRestartEvent.name]: upgradeWillRestartEvent,
  [upgradeErrorEvent.name]: upgradeErrorEvent,
  [dialogRequestedEvent.name]: dialogRequestedEvent,
  [toolchainsProgressEvent.name]: toolchainsProgressEvent,
  [toolchainsMissingEvent.name]: toolchainsMissingEvent,
  [toolchainsChangedEvent.name]: toolchainsChangedEvent
} satisfies Record<string, EventContract>

export type DeepchatEventCatalog = typeof DEEPCHAT_EVENT_CATALOG
export type DeepchatEventName = keyof DeepchatEventCatalog
export type DeepchatEventContract<T extends DeepchatEventName> = DeepchatEventCatalog[T]
export type DeepchatEventPayload<T extends DeepchatEventName> = EventContractPayload<
  DeepchatEventContract<T>
>
export type DeepchatEventPublisher = <T extends DeepchatEventName>(
  name: T,
  payload: DeepchatEventPayload<T>
) => void

export type DeepchatEventEnvelope<T extends DeepchatEventName = DeepchatEventName> = {
  name: T
  payload: DeepchatEventPayload<T>
}

export function hasDeepchatEventContract(name: string): name is DeepchatEventName {
  return Object.prototype.hasOwnProperty.call(DEEPCHAT_EVENT_CATALOG, name)
}

export function getDeepchatEventContract<T extends DeepchatEventName>(
  name: T
): DeepchatEventContract<T> {
  return DEEPCHAT_EVENT_CATALOG[name]
}

export function createDeepchatEventEnvelope<T extends DeepchatEventName>(
  name: T,
  payload: unknown
): DeepchatEventEnvelope<T> {
  const contract = getDeepchatEventContract(name)
  return {
    name,
    payload: (contract.transform ? contract.transform(payload) : payload) as DeepchatEventPayload<T>
  }
}

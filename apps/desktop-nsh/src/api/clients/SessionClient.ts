import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/sessions.events'
import * as routes from '@shared/contracts/routes/sessions.routes'
import type { DeepchatEventPayload } from '@shared/contracts/events'
import type { DeepchatRouteInput } from '@shared/contracts/routes'

import type {
  AgentTapeContextOptions,
  AttachmentFallbackPolicy,
  CreateSessionInput,
  PermissionMode,
  SendMessageInput,
  UserMessageInlineItem
} from '@shared/types/agent-interface'
import type { ToolModeOverride } from '@shared/toolMode'
import type {
  ExportTapeInspectorSupportTraceInput,
  GetTapeInspectorRecordDetailInput,
  ListTapeInspectorEvidenceInput,
  ListTapeInspectorPageInput,
  ResolveTapeInspectorEvidenceEntriesInput
} from '@shared/types/tape-inspector'
import { getDeepchatBridge } from './core'

export function createSessionClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function createDraftSession(agentId: string, projectDir: string | null) {
    return await bridge.invoke(routes.sessionsCreateDraftRoute.name, { agentId, projectDir })
  }

  async function discardDraftSession(sessionId: string) {
    return await bridge.invoke(routes.sessionsDiscardDraftRoute.name, { sessionId })
  }
  async function create(input: CreateSessionInput, options?: { submissionId?: string }) {
    return await bridge.invoke(
      routes.sessionsCreateRoute.name,
      routes.sessionsCreateRoute.input.parse({
        ...input,
        ...(options?.submissionId ? { submissionId: options.submissionId } : {})
      })
    )
  }

  async function restore(sessionId: string, limit?: number) {
    return await bridge.invoke(routes.sessionsRestoreRoute.name, { sessionId, limit })
  }

  async function searchReferenceCandidates(input: {
    projectDir: string | null
    query: string
    excludeSessionId?: string
  }) {
    return await bridge.invoke(
      routes.sessionsSearchReferenceCandidatesRoute.name,
      routes.sessionsSearchReferenceCandidatesRoute.input.parse(input)
    )
  }

  async function resolveReference(input: {
    sessionId: string
    expectedTapeIncarnationId?: string
  }) {
    return await bridge.invoke(
      routes.sessionsResolveReferenceRoute.name,
      routes.sessionsResolveReferenceRoute.input.parse(input)
    )
  }

  async function listMessagesPage(
    sessionId: string,
    options?: {
      cursor?: { orderSeq: number; id: string } | null
      limit?: number
    }
  ) {
    return await bridge.invoke(
      routes.sessionsListMessagesPageRoute.name,
      routes.sessionsListMessagesPageRoute.input.parse({
        sessionId,
        cursor: options?.cursor,
        limit: options?.limit
      })
    )
  }

  async function activate(sessionId: string) {
    return await bridge.invoke(routes.sessionsActivateRoute.name, { sessionId })
  }

  async function deactivate() {
    return await bridge.invoke(routes.sessionsDeactivateRoute.name, {})
  }

  async function getActive() {
    return await bridge.invoke(routes.sessionsGetActiveRoute.name, {})
  }

  async function list(filters?: {
    agentId?: string
    projectDir?: string
    includeSubagents?: boolean
    parentSessionId?: string
  }) {
    return await bridge.invoke(routes.sessionsListRoute.name, filters ?? {})
  }

  async function listLightweight(input?: {
    limit?: number
    cursor?: { updatedAt: number; id: string } | null
    includeSubagents?: boolean
    includeDrafts?: boolean
    projectDir?: string
    projectDirs?: Array<string | null>
    isPinned?: boolean
    agentId?: string
    prioritizeSessionId?: string
    query?: string
  }) {
    return await bridge.invoke(
      routes.sessionsListLightweightRoute.name,
      routes.sessionsListLightweightRoute.input.parse(input ?? {})
    )
  }

  async function getLightweightByIds(sessionIds: string[]) {
    const result = await bridge.invoke(routes.sessionsGetLightweightByIdsRoute.name, { sessionIds })
    return result.items
  }

  async function ensureAcpDraftSession(input: {
    agentId: string
    projectDir: string
    permissionMode?: PermissionMode
  }) {
    const result = await bridge.invoke(routes.sessionsEnsureAcpDraftRoute.name, input)
    return result
  }

  async function listPendingInputs(sessionId: string) {
    return await bridge.invoke(routes.sessionsListPendingInputsRoute.name, { sessionId })
  }

  async function resumePendingQueue(sessionId: string) {
    return await bridge.invoke(routes.sessionsResumePendingQueueRoute.name, { sessionId })
  }

  async function retryPendingQueueInput(sessionId: string, itemId: string) {
    return await bridge.invoke(routes.sessionsRetryPendingQueueInputRoute.name, {
      sessionId,
      itemId
    })
  }

  async function queuePendingInput(sessionId: string, content: string | SendMessageInput) {
    const input = routes.sessionsQueuePendingInputRoute.input.parse({ sessionId, content })
    const result = await bridge.invoke(routes.sessionsQueuePendingInputRoute.name, input)
    return result.item
  }

  async function updateQueuedInput(
    sessionId: string,
    itemId: string,
    content: string | SendMessageInput
  ) {
    const input = routes.sessionsUpdateQueuedInputRoute.input.parse({ sessionId, itemId, content })
    const result = await bridge.invoke(routes.sessionsUpdateQueuedInputRoute.name, input)
    return result.item
  }

  async function moveQueuedInput(sessionId: string, itemId: string, toIndex: number) {
    const result = await bridge.invoke(routes.sessionsMoveQueuedInputRoute.name, {
      sessionId,
      itemId,
      toIndex
    })
    return result.items
  }

  async function steerPendingInput(sessionId: string, itemId: string) {
    const result = await bridge.invoke(routes.sessionsSteerPendingInputRoute.name, {
      sessionId,
      itemId
    })
    return result.item
  }

  async function deletePendingInput(sessionId: string, itemId: string) {
    await bridge.invoke(routes.sessionsDeletePendingInputRoute.name, {
      sessionId,
      itemId
    })
  }

  async function resolveBlockedPendingInput(
    sessionId: string,
    itemId: string,
    action: 'retry' | 'send_without_image_content'
  ) {
    const result = await bridge.invoke(routes.sessionsResolveBlockedPendingInputRoute.name, {
      sessionId,
      itemId,
      action
    })
    return result.item
  }

  async function retryMessage(
    sessionId: string,
    messageId: string,
    options?: { attachmentFallbackPolicy?: AttachmentFallbackPolicy }
  ) {
    return await bridge.invoke(routes.sessionsRetryMessageRoute.name, {
      sessionId,
      messageId,
      ...(options?.attachmentFallbackPolicy
        ? { attachmentFallbackPolicy: options.attachmentFallbackPolicy }
        : {})
    })
  }

  async function deleteMessage(sessionId: string, messageId: string) {
    await bridge.invoke(routes.sessionsDeleteMessageRoute.name, { sessionId, messageId })
  }

  async function editUserMessage(
    sessionId: string,
    messageId: string,
    text: string,
    inlineItems?: UserMessageInlineItem[]
  ) {
    const result = await bridge.invoke(routes.sessionsEditUserMessageRoute.name, {
      sessionId,
      messageId,
      text,
      ...(inlineItems ? { inlineItems } : {})
    })
    return result.message
  }

  async function forkSession(sourceSessionId: string, targetMessageId: string, newTitle?: string) {
    const result = await bridge.invoke(routes.sessionsForkRoute.name, {
      sourceSessionId,
      targetMessageId,
      newTitle
    })
    return result.session
  }

  async function searchHistory(query: string, options?: { limit?: number }) {
    const result = await bridge.invoke(routes.sessionsSearchHistoryRoute.name, {
      query,
      options
    })
    return result.hits
  }

  async function getSearchResults(messageId: string, searchId?: string) {
    const result = await bridge.invoke(routes.sessionsGetSearchResultsRoute.name, {
      messageId,
      searchId
    })
    return result.results
  }

  async function getTapeContext(
    sessionId: string,
    entryIds: number[],
    options?: AgentTapeContextOptions
  ) {
    const result = await bridge.invoke(routes.sessionsGetTapeContextRoute.name, {
      sessionId,
      entryIds,
      options
    })
    return result.context
  }

  async function listTapeInspectorPage(input: ListTapeInspectorPageInput) {
    return await bridge.invoke(routes.sessionsListTapeInspectorPageRoute.name, input)
  }

  async function listTapeInspectorEvidence(input: ListTapeInspectorEvidenceInput) {
    return await bridge.invoke(routes.sessionsListTapeInspectorEvidenceRoute.name, input)
  }

  async function resolveTapeInspectorEvidenceEntries(
    input: ResolveTapeInspectorEvidenceEntriesInput
  ) {
    return await bridge.invoke(routes.sessionsResolveTapeInspectorEvidenceEntriesRoute.name, input)
  }

  async function getTapeInspectorRecordDetail(input: GetTapeInspectorRecordDetailInput) {
    return await bridge.invoke(routes.sessionsGetTapeInspectorRecordDetailRoute.name, input)
  }

  async function exportTapeInspectorSupportTrace(input: ExportTapeInspectorSupportTraceInput) {
    return await bridge.invoke(routes.sessionsExportTapeInspectorSupportTraceRoute.name, input)
  }

  async function subscribeTapeInspectorHead(sessionId: string, subscriptionId: string) {
    return await bridge.invoke(routes.sessionsSubscribeTapeInspectorHeadRoute.name, {
      sessionId,
      subscriptionId
    })
  }

  async function unsubscribeTapeInspectorHead(subscriptionId: string) {
    return await bridge.invoke(routes.sessionsUnsubscribeTapeInspectorHeadRoute.name, {
      subscriptionId
    })
  }

  async function listMessageTraces(messageId: string) {
    const result = await bridge.invoke(routes.sessionsListMessageTracesRoute.name, { messageId })
    return result.traces
  }

  async function listMessageTraceDiagnostics(messageId: string) {
    const result = await bridge.invoke(routes.sessionsListMessageTracesRoute.name, { messageId })
    const manifests = Array.isArray(result.manifests) ? result.manifests : []
    return {
      traces: result.traces,
      manifests,
      nestedExecutions: result.nestedExecutions
    }
  }

  async function listMessageViewManifests(messageId: string) {
    const result = await bridge.invoke(routes.sessionsListMessageTracesRoute.name, { messageId })
    const manifests = Array.isArray(result.manifests) ? result.manifests : []
    return manifests
  }

  async function translateText(text: string, locale?: string, agentId?: string) {
    const result = await bridge.invoke(routes.sessionsTranslateTextRoute.name, {
      text,
      locale,
      agentId
    })
    return result.text
  }

  async function getAgents() {
    const result = await bridge.invoke(routes.sessionsGetAgentsRoute.name, {})
    return result.agents
  }

  async function getUsageDashboard() {
    const result = await bridge.invoke(routes.sessionsGetUsageDashboardRoute.name, {})
    return result.dashboard
  }

  async function renameSession(sessionId: string, title: string) {
    const result = await bridge.invoke(routes.sessionsRenameRoute.name, { sessionId, title })
    return result.session
  }

  async function toggleSessionPinned(sessionId: string, pinned: boolean) {
    const result = await bridge.invoke(routes.sessionsTogglePinnedRoute.name, { sessionId, pinned })
    return result.session
  }

  async function clearSessionMessages(sessionId: string) {
    await bridge.invoke(routes.sessionsClearMessagesRoute.name, { sessionId })
  }

  async function compactSession(sessionId: string) {
    return await bridge.invoke(routes.sessionsCompactRoute.name, { sessionId })
  }

  async function getCompactionSnapshot(sessionId: string) {
    return await bridge.invoke(routes.sessionsGetCompactionSnapshotRoute.name, { sessionId })
  }

  async function getContextOccupancy(sessionId: string) {
    return await bridge.invoke(routes.sessionsGetContextOccupancyRoute.name, { sessionId })
  }

  async function exportSession(
    sessionId: string,
    format: 'markdown' | 'html' | 'txt' | 'nowledge-mem'
  ) {
    return await bridge.invoke(routes.sessionsExportRoute.name, {
      sessionId,
      format
    })
  }

  async function exportSessionToObsidian(sessionId: string, options?: { chooseVault?: boolean }) {
    return await bridge.invoke(routes.sessionsExportToObsidianRoute.name, {
      sessionId,
      ...(options?.chooseVault !== undefined ? { chooseVault: options.chooseVault } : {})
    })
  }

  async function deleteSession(sessionId: string) {
    await bridge.invoke(routes.sessionsDeleteRoute.name, { sessionId })
  }

  async function getAgentTransferImpact(agentId: string) {
    const result = await bridge.invoke(routes.sessionsGetAgentTransferImpactRoute.name, { agentId })
    return result.impact
  }

  async function moveAgentSessions(fromAgentId: string, toAgentId: string) {
    return await bridge.invoke(routes.sessionsMoveAgentSessionsRoute.name, {
      fromAgentId,
      toAgentId
    })
  }

  async function deleteAgentSessions(agentId: string) {
    const result = await bridge.invoke(routes.sessionsDeleteAgentSessionsRoute.name, { agentId })
    return result.deletedSessionIds
  }

  async function moveSessionToAgent(sessionId: string, toAgentId: string) {
    const result = await bridge.invoke(routes.sessionsMoveToAgentRoute.name, {
      sessionId,
      toAgentId
    })
    return result.session
  }

  async function getAcpSessionCommands(sessionId: string) {
    const result = await bridge.invoke(routes.sessionsGetAcpSessionCommandsRoute.name, {
      sessionId
    })
    return result.commands
  }

  async function getAcpSessionConfigOptions(sessionId: string) {
    const result = await bridge.invoke(routes.sessionsGetAcpSessionConfigOptionsRoute.name, {
      sessionId
    })
    return result.state
  }

  async function setAcpSessionConfigOption(
    sessionId: string,
    configId: string,
    value: string | boolean
  ) {
    const result = await bridge.invoke(routes.sessionsSetAcpSessionConfigOptionRoute.name, {
      sessionId,
      configId,
      value
    })
    return result.state
  }

  async function getPermissionMode(sessionId: string) {
    const result = await bridge.invoke(routes.sessionsGetPermissionModeRoute.name, { sessionId })
    return result.mode
  }

  async function setPermissionMode(sessionId: string, mode: PermissionMode) {
    await bridge.invoke(routes.sessionsSetPermissionModeRoute.name, { sessionId, mode })
  }

  async function setSessionModel(sessionId: string, providerId: string, modelId: string) {
    const result = await bridge.invoke(routes.sessionsSetModelRoute.name, {
      sessionId,
      providerId,
      modelId
    })
    return result.session
  }

  async function setSessionToolMode(sessionId: string, override: ToolModeOverride) {
    const result = await bridge.invoke(routes.sessionsSetToolModeRoute.name, {
      sessionId,
      override
    })
    return result.session
  }

  async function setSessionProjectDir(sessionId: string, projectDir: string | null) {
    const result = await bridge.invoke(routes.sessionsSetProjectDirRoute.name, {
      sessionId,
      projectDir
    })
    return result.session
  }

  async function getSessionGenerationSettings(sessionId: string) {
    const result = await bridge.invoke(routes.sessionsGetGenerationSettingsRoute.name, {
      sessionId
    })
    return result.settings
  }

  async function getSessionDisabledAgentTools(sessionId: string) {
    const result = await bridge.invoke(routes.sessionsGetDisabledAgentToolsRoute.name, {
      sessionId
    })
    return result.disabledAgentTools
  }

  async function updateSessionDisabledAgentTools(sessionId: string, disabledAgentTools: string[]) {
    const result = await bridge.invoke(routes.sessionsUpdateDisabledAgentToolsRoute.name, {
      sessionId,
      disabledAgentTools
    })
    return result.disabledAgentTools
  }

  async function updateSessionGenerationSettings(
    sessionId: string,
    settings: DeepchatRouteInput<
      typeof routes.sessionsUpdateGenerationSettingsRoute.name
    >['settings']
  ) {
    const result = await bridge.invoke(routes.sessionsUpdateGenerationSettingsRoute.name, {
      sessionId,
      settings
    })
    return result.settings
  }

  function onUpdated(
    listener: (payload: {
      sessionIds: string[]
      reason:
        | 'created'
        | 'activated'
        | 'deactivated'
        | 'list-refreshed'
        | 'updated'
        | 'deleted'
        | 'synced'
      activeSessionId?: string | null
      webContentsId?: number
    }) => void
  ) {
    return bridge.on(events.sessionsUpdatedEvent.name, listener)
  }

  function onStatusChanged(
    listener: (payload: {
      sessionId: string
      status: 'idle' | 'generating' | 'error'
      version: number
    }) => void
  ) {
    return bridge.on(events.sessionsStatusChangedEvent.name, listener)
  }

  function onCompactionChanged(
    listener: (
      payload: DeepchatEventPayload<typeof events.sessionsCompactionChangedEvent.name>
    ) => void
  ) {
    return bridge.on(events.sessionsCompactionChangedEvent.name, listener)
  }

  function onPendingInputsChanged(
    listener: (payload: { sessionId: string; version: number }) => void
  ) {
    return bridge.on(events.sessionsPendingInputsChangedEvent.name, listener)
  }

  function onMessagesChanged(
    listener: (
      payload: DeepchatEventPayload<typeof events.sessionsMessagesChangedEvent.name>
    ) => void
  ) {
    return bridge.on(events.sessionsMessagesChangedEvent.name, listener)
  }

  function onTapeInspectorHeadChanged(
    listener: (
      payload: DeepchatEventPayload<typeof events.sessionsTapeInspectorHeadChangedEvent.name>
    ) => void
  ) {
    return bridge.on(events.sessionsTapeInspectorHeadChangedEvent.name, listener)
  }

  function onAcpCommandsReady(
    listener: (payload: {
      conversationId: string
      agentId: string
      commands: Array<{
        name: string
        description: string
        input?: { hint: string } | null
      }>
      version: number
    }) => void
  ) {
    return bridge.on(events.sessionsAcpCommandsReadyEvent.name, listener)
  }

  function onAcpModesReady(
    listener: (payload: {
      conversationId?: string
      agentId: string
      workdir: string
      current: string
      available: Array<{ id: string; name: string; description: string }>
      version: number
    }) => void
  ) {
    return bridge.on(events.sessionsAcpModesReadyEvent.name, listener)
  }

  function onAcpConfigOptionsReady(
    listener: (payload: {
      conversationId?: string
      agentId: string
      workdir: string
      configState: {
        source: 'configOptions' | 'legacy'
        options: Array<{
          id: string
          label: string
          description?: string | null
          type: 'select' | 'boolean'
          category?: string | null
          currentValue: string | boolean
          options?: Array<{
            value: string
            label: string
            description?: string | null
            groupId?: string | null
            groupLabel?: string | null
          }>
        }>
      }
      version: number
    }) => void
  ) {
    return bridge.on(events.sessionsAcpConfigOptionsReadyEvent.name, listener)
  }

  return {
    createDraftSession,
    discardDraftSession,
    create,
    restore,
    searchReferenceCandidates,
    resolveReference,
    listMessagesPage,
    activate,
    deactivate,
    getActive,
    list,
    listLightweight,
    getLightweightByIds,
    ensureAcpDraftSession,
    listPendingInputs,
    resumePendingQueue,
    retryPendingQueueInput,
    queuePendingInput,
    updateQueuedInput,
    moveQueuedInput,
    steerPendingInput,
    deletePendingInput,
    resolveBlockedPendingInput,
    retryMessage,
    deleteMessage,
    editUserMessage,
    forkSession,
    searchHistory,
    getSearchResults,
    getTapeContext,
    listTapeInspectorPage,
    listTapeInspectorEvidence,
    resolveTapeInspectorEvidenceEntries,
    getTapeInspectorRecordDetail,
    exportTapeInspectorSupportTrace,
    subscribeTapeInspectorHead,
    unsubscribeTapeInspectorHead,
    listMessageTraces,
    listMessageTraceDiagnostics,
    listMessageViewManifests,
    translateText,
    getAgents,
    getUsageDashboard,
    renameSession,
    toggleSessionPinned,
    clearSessionMessages,
    compactSession,
    getCompactionSnapshot,
    getContextOccupancy,
    exportSession,
    exportSessionToObsidian,
    deleteSession,
    getAgentTransferImpact,
    moveAgentSessions,
    deleteAgentSessions,
    moveSessionToAgent,
    getAcpSessionCommands,
    getAcpSessionConfigOptions,
    setAcpSessionConfigOption,
    getPermissionMode,
    setPermissionMode,
    setSessionModel,
    setSessionToolMode,
    setSessionProjectDir,
    getSessionGenerationSettings,
    getSessionDisabledAgentTools,
    updateSessionDisabledAgentTools,
    updateSessionGenerationSettings,
    onUpdated,
    onStatusChanged,
    onCompactionChanged,
    onPendingInputsChanged,
    onMessagesChanged,
    onTapeInspectorHeadChanged,
    onAcpModesReady,
    onAcpCommandsReady,
    onAcpConfigOptionsReady
  }
}

export type SessionClient = ReturnType<typeof createSessionClient>

import {
  chatCancelSubmissionRoute,
  chatDismissToolInteractionRoute,
  chatRespondToolInteractionRoute,
  chatSendMessageRoute,
  chatSteerActiveTurnRoute,
  chatStopStreamRoute,
  sessionsActivateRoute,
  sessionsClearMessagesRoute,
  sessionsCompactRoute,
  sessionsConvertPendingInputToSteerRoute,
  sessionsCreateRoute,
  sessionsCreateDraftRoute,
  sessionsDiscardDraftRoute,
  sessionsDeleteAgentSessionsRoute,
  sessionsDeleteMessageRoute,
  sessionsDeletePendingInputRoute,
  sessionsDeleteRoute,
  sessionsDeactivateRoute,
  sessionsEditUserMessageRoute,
  sessionsEnsureAcpDraftRoute,
  sessionsExportTapeInspectorSupportTraceRoute,
  sessionsExportRoute,
  sessionsExportToObsidianRoute,
  sessionsForkRoute,
  sessionsGetAcpSessionCommandsRoute,
  sessionsGetAcpSessionConfigOptionsRoute,
  sessionsGetActiveRoute,
  sessionsGetAgentsRoute,
  sessionsGetAgentTransferImpactRoute,
  sessionsGetCompactionSnapshotRoute,
  sessionsGetContextOccupancyRoute,
  sessionsGetDisabledAgentToolsRoute,
  sessionsGetTapeInspectorRecordDetailRoute,
  sessionsGetGenerationSettingsRoute,
  sessionsGetLightweightByIdsRoute,
  sessionsGetPermissionModeRoute,
  sessionsGetSearchResultsRoute,
  sessionsGetTapeContextRoute,
  sessionsGetUsageDashboardRoute,
  sessionsListLightweightRoute,
  sessionsListMessagesPageRoute,
  sessionsListMessageTracesRoute,
  sessionsListPendingInputsRoute,
  sessionsListRoute,
  sessionsListTapeInspectorEvidenceRoute,
  sessionsListTapeInspectorPageRoute,
  sessionsResolveTapeInspectorEvidenceEntriesRoute,
  sessionsSubscribeTapeInspectorHeadRoute,
  sessionsUnsubscribeTapeInspectorHeadRoute,
  sessionsMoveAgentSessionsRoute,
  sessionsMoveQueuedInputRoute,
  sessionsMoveToAgentRoute,
  sessionsQueuePendingInputRoute,
  sessionsRenameRoute,
  sessionsResumePendingQueueRoute,
  sessionsRestoreRoute,
  sessionsResolveReferenceRoute,
  sessionsResolveBlockedPendingInputRoute,
  sessionsRetryMessageRoute,
  sessionsRetryPendingQueueInputRoute,
  sessionsSearchHistoryRoute,
  sessionsSearchReferenceCandidatesRoute,
  sessionsSetAcpSessionConfigOptionRoute,
  sessionsSetModelRoute,
  sessionsSetToolModeRoute,
  sessionsSetPermissionModeRoute,
  sessionsSetProjectDirRoute,
  sessionsSteerPendingInputRoute,
  sessionsTogglePinnedRoute,
  sessionsTranslateTextRoute,
  sessionsUpdateDisabledAgentToolsRoute,
  sessionsUpdateGenerationSettingsRoute,
  sessionsUpdateQueuedInputRoute
} from '@shared/contracts/routes'
import type { SessionPermissionPort } from '@/session/contracts'
import type { UsageStatsService } from '@/session/usageStatsService'
import type { AgentSessionExportService } from '@/exporter/agentSessionExporter'
import { listAvailableAgents } from '@/agent/shared/availableAgentCatalog'
import type { TapeInspectorHeadWatcher } from '@/tape/application/traceInspectorHeadWatcher'
import {
  createRouteMap,
  routeEntry,
  requireRendererCaller,
  type DeepchatRouteMap
} from '@/routes/routeRegistry'
import type { Scheduler } from '@/routes/scheduler'
import type { SessionAgentAssignmentPort, SessionLifecyclePort, SessionTurnPort } from './contracts'
import type { SessionQuery } from './query'
import {
  SessionService,
  type SessionServiceDesktopPort,
  type SessionServiceProjectionPort
} from './sessionService'
import { ChatService, type ChatServiceProjectionPort } from './chatService'
import type { SessionHistorySearch } from './sessionHistorySearch'
import type { SessionTranslation } from './sessionTranslation'
import type { AgentSettingsPort } from '@/agent/settings'
import { SubmissionCancellationRegistry } from './submissionCancellationRegistry'
import type { SessionReferences } from './data/sessionReferences'

export type SessionRouteProjectionPort = SessionServiceProjectionPort &
  ChatServiceProjectionPort &
  Pick<
    SessionQuery,
    | 'listLightweight'
    | 'getLightweightByIds'
    | 'getSearchResults'
    | 'requireSession'
    | 'getTapeContext'
    | 'listTapeInspectorPage'
    | 'listTapeInspectorEvidence'
    | 'resolveTapeInspectorEvidenceEntries'
    | 'getTapeInspectorRecordDetail'
    | 'exportTapeInspectorSupportTrace'
    | 'listMessageTraces'
    | 'listMessageViewManifests'
    | 'listNestedExecutionAudit'
    | 'renameSession'
    | 'toggleSessionPinned'
  >

export interface PendingSessionRestoreRecoveryDependencies {
  getDimBinding(sessionId: string): { status?: string } | null | undefined
  openDimSession(sessionId: string): Promise<unknown>
  listPendingRows(sessionId: string): ReadonlyArray<{ id: string }>
  hasLiveInFlightGeneration(sessionId: string): boolean | Promise<boolean>
  recoverPendingMessages(options: {
    sessionId: string
    forceRecoverMessagesBySession: ReadonlyMap<string, ReadonlySet<string>>
  }): number
}

export async function recoverPendingSessionBeforeRestore(
  sessionId: string,
  deps: PendingSessionRestoreRecoveryDependencies
): Promise<boolean> {
  const binding = deps.getDimBinding(sessionId)
  const pendingRows = deps.listPendingRows(sessionId)
  if (binding) {
    if (binding.status === 'generating' || pendingRows.length > 0) {
      await deps.openDimSession(sessionId)
    }
    return false
  }
  if (pendingRows.length === 0) {
    return false
  }
  if (await deps.hasLiveInFlightGeneration(sessionId)) {
    return false
  }
  const initialPendingIds = new Set(pendingRows.map((row) => row.id))
  const remainingPendingIds = new Set(
    deps
      .listPendingRows(sessionId)
      .map((row) => row.id)
      .filter((id) => initialPendingIds.has(id))
  )
  if (remainingPendingIds.size === 0) {
    return false
  }
  return (
    deps.recoverPendingMessages({
      sessionId,
      forceRecoverMessagesBySession: new Map([[sessionId, remainingPendingIds]])
    }) > 0
  )
}

export function createSessionRoutes(deps: {
  lifecycle: SessionLifecyclePort
  projection: SessionRouteProjectionPort
  desktop: SessionServiceDesktopPort
  turn: SessionTurnPort
  assignment: SessionAgentAssignmentPort
  permission: Pick<SessionPermissionPort, 'clearSessionPermissions'>
  agentSettings: Pick<AgentSettingsPort, 'listAgents' | 'getAcpEnabled'>
  scheduler: Scheduler
  historySearch: Pick<SessionHistorySearch, 'search'>
  exportService: Pick<AgentSessionExportService, 'export' | 'exportToObsidian'>
  translation: Pick<SessionTranslation, 'translate'>
  usageStats: Pick<UsageStatsService, 'getDashboard'>
  tapeInspectorHeadWatcher: Pick<TapeInspectorHeadWatcher, 'subscribe' | 'unsubscribe'>
  sessionReferences: Pick<SessionReferences, 'searchCandidates' | 'resolve'>
  onBeforeRestoreSession?: (sessionId: string) => Promise<void>
}): DeepchatRouteMap {
  const submissionCancellations = new SubmissionCancellationRegistry()
  const sessionService = new SessionService({
    lifecycle: deps.lifecycle,
    projection: deps.projection,
    desktop: deps.desktop,
    scheduler: deps.scheduler
  })
  const chatService = new ChatService({
    turn: deps.turn,
    projection: deps.projection,
    sessionPermissionPort: deps.permission,
    scheduler: deps.scheduler
  })

  async function withSubmissionCancellation<T>(
    webContentsId: number,
    submissionId: string | undefined,
    task: (signal?: AbortSignal) => Promise<T>
  ): Promise<T> {
    if (!submissionId) return await task()
    const registration = submissionCancellations.register(webContentsId, submissionId)
    try {
      return await task(registration.signal)
    } finally {
      registration.unregister()
    }
  }

  return createRouteMap([
    routeEntry(sessionsCreateDraftRoute, async (rawInput, context) => {
      const input = sessionsCreateDraftRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      return sessionsCreateDraftRoute.output.parse({
        sessionId: await deps.lifecycle.createDraftSession(
          input.agentId,
          input.projectDir,
          caller.webContentsId
        )
      })
    }),
    routeEntry(sessionsDiscardDraftRoute, async (rawInput, context) => {
      const input = sessionsDiscardDraftRoute.input.parse(rawInput)
      return sessionsDiscardDraftRoute.output.parse({
        discarded: await deps.lifecycle.discardDraftSession(
          input.sessionId,
          requireRendererCaller(context).webContentsId
        )
      })
    }),
    routeEntry(sessionsCreateRoute, async (rawInput, context) => {
      const input = sessionsCreateRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      const { submissionId, ...createInput } = input
      const created = await withSubmissionCancellation(
        caller.webContentsId,
        submissionId,
        async (signal) =>
          signal
            ? await sessionService.createSession(createInput, caller, { signal })
            : await sessionService.createSession(createInput, caller)
      )
      const { initialTurn, initialTurnUnconfirmed, ...session } = created
      return sessionsCreateRoute.output.parse({
        session,
        ...(initialTurn ? { initialTurn } : {}),
        ...(initialTurnUnconfirmed ? { initialTurnUnconfirmed } : {})
      })
    }),
    routeEntry(sessionsRestoreRoute, async (rawInput) => {
      const input = sessionsRestoreRoute.input.parse(rawInput)
      if (deps.onBeforeRestoreSession) {
        try {
          await deps.onBeforeRestoreSession(input.sessionId)
        } catch {
          // Best-effort reconciliation before restoring persisted rows
        }
      }
      return sessionsRestoreRoute.output.parse(
        await sessionService.restoreSession(input.sessionId, input.limit)
      )
    }),
    routeEntry(sessionsListMessagesPageRoute, async (rawInput) => {
      const input = sessionsListMessagesPageRoute.input.parse(rawInput)
      const page = await sessionService.listMessagesPage(input.sessionId, {
        cursor: input.cursor ?? null,
        limit: input.limit
      })
      return sessionsListMessagesPageRoute.output.parse(page)
    }),
    routeEntry(sessionsListRoute, async (rawInput) => {
      const input = sessionsListRoute.input.parse(rawInput)
      return sessionsListRoute.output.parse({
        sessions: await sessionService.listSessions(input)
      })
    }),
    routeEntry(sessionsListLightweightRoute, async (rawInput) => {
      const input = sessionsListLightweightRoute.input.parse(rawInput)
      return sessionsListLightweightRoute.output.parse(await deps.projection.listLightweight(input))
    }),
    routeEntry(sessionsSearchReferenceCandidatesRoute, async (rawInput, context) => {
      const input = sessionsSearchReferenceCandidatesRoute.input.parse(rawInput)
      requireRendererCaller(context)
      return sessionsSearchReferenceCandidatesRoute.output.parse({
        items: deps.sessionReferences.searchCandidates(input)
      })
    }),
    routeEntry(sessionsResolveReferenceRoute, async (rawInput, context) => {
      const input = sessionsResolveReferenceRoute.input.parse(rawInput)
      requireRendererCaller(context)
      return sessionsResolveReferenceRoute.output.parse({
        reference: await deps.sessionReferences.resolve(
          input.sessionId,
          input.expectedTapeIncarnationId
        )
      })
    }),
    routeEntry(sessionsGetLightweightByIdsRoute, async (rawInput) => {
      const input = sessionsGetLightweightByIdsRoute.input.parse(rawInput)
      return sessionsGetLightweightByIdsRoute.output.parse({
        items: await deps.projection.getLightweightByIds(input.sessionIds)
      })
    }),
    routeEntry(sessionsActivateRoute, async (rawInput, context) => {
      const input = sessionsActivateRoute.input.parse(rawInput)
      await sessionService.activateSession(requireRendererCaller(context), input.sessionId)
      return sessionsActivateRoute.output.parse({ activated: true })
    }),
    routeEntry(sessionsDeactivateRoute, async (rawInput, context) => {
      sessionsDeactivateRoute.input.parse(rawInput)
      await sessionService.deactivateSession(requireRendererCaller(context))
      return sessionsDeactivateRoute.output.parse({ deactivated: true })
    }),
    routeEntry(sessionsGetActiveRoute, async (rawInput, context) => {
      sessionsGetActiveRoute.input.parse(rawInput)
      return sessionsGetActiveRoute.output.parse({
        session: await sessionService.getActiveSession(requireRendererCaller(context))
      })
    }),
    routeEntry(sessionsEnsureAcpDraftRoute, async (rawInput, context) => {
      const input = sessionsEnsureAcpDraftRoute.input.parse(rawInput)
      return sessionsEnsureAcpDraftRoute.output.parse(
        await deps.lifecycle.ensureAcpDraftSession(
          input,
          requireRendererCaller(context).webContentsId
        )
      )
    }),
    routeEntry(sessionsListPendingInputsRoute, async (rawInput) => {
      const input = sessionsListPendingInputsRoute.input.parse(rawInput)
      const [items, resumeAvailable] = await Promise.all([
        deps.turn.listPendingInputs(input.sessionId),
        deps.turn.isPendingQueueResumeAvailable(input.sessionId)
      ])
      return sessionsListPendingInputsRoute.output.parse({
        items,
        resumeAvailable
      })
    }),
    routeEntry(sessionsResumePendingQueueRoute, async (rawInput) => {
      const input = sessionsResumePendingQueueRoute.input.parse(rawInput)
      return sessionsResumePendingQueueRoute.output.parse({
        started: await deps.turn.resumePendingQueue(input.sessionId)
      })
    }),
    routeEntry(sessionsRetryPendingQueueInputRoute, async (rawInput) => {
      const input = sessionsRetryPendingQueueInputRoute.input.parse(rawInput)
      return sessionsRetryPendingQueueInputRoute.output.parse(
        await deps.turn.retryPendingQueueInput(input.sessionId, input.itemId)
      )
    }),
    routeEntry(sessionsQueuePendingInputRoute, async (rawInput) => {
      const input = sessionsQueuePendingInputRoute.input.parse(rawInput)
      return sessionsQueuePendingInputRoute.output.parse({
        item: await deps.turn.queuePendingInput(input.sessionId, input.content)
      })
    }),
    routeEntry(sessionsUpdateQueuedInputRoute, async (rawInput) => {
      const input = sessionsUpdateQueuedInputRoute.input.parse(rawInput)
      return sessionsUpdateQueuedInputRoute.output.parse({
        item: await deps.turn.updateQueuedInput(input.sessionId, input.itemId, input.content)
      })
    }),
    routeEntry(sessionsMoveQueuedInputRoute, async (rawInput) => {
      const input = sessionsMoveQueuedInputRoute.input.parse(rawInput)
      return sessionsMoveQueuedInputRoute.output.parse({
        items: await deps.turn.moveQueuedInput(input.sessionId, input.itemId, input.toIndex)
      })
    }),
    routeEntry(sessionsConvertPendingInputToSteerRoute, async (rawInput) => {
      const input = sessionsConvertPendingInputToSteerRoute.input.parse(rawInput)
      return sessionsConvertPendingInputToSteerRoute.output.parse({
        item: await deps.turn.convertPendingInputToSteer(input.sessionId, input.itemId)
      })
    }),
    routeEntry(sessionsSteerPendingInputRoute, async (rawInput) => {
      const input = sessionsSteerPendingInputRoute.input.parse(rawInput)
      return sessionsSteerPendingInputRoute.output.parse({
        item: await deps.turn.steerPendingInput(input.sessionId, input.itemId)
      })
    }),
    routeEntry(sessionsDeletePendingInputRoute, async (rawInput) => {
      const input = sessionsDeletePendingInputRoute.input.parse(rawInput)
      await deps.turn.deletePendingInput(input.sessionId, input.itemId)
      return sessionsDeletePendingInputRoute.output.parse({ deleted: true })
    }),
    routeEntry(sessionsResolveBlockedPendingInputRoute, async (rawInput) => {
      const input = sessionsResolveBlockedPendingInputRoute.input.parse(rawInput)
      return sessionsResolveBlockedPendingInputRoute.output.parse({
        item: await deps.turn.resolveBlockedPendingInput(
          input.sessionId,
          input.itemId,
          input.action
        )
      })
    }),
    routeEntry(sessionsRetryMessageRoute, async (rawInput) => {
      const input = sessionsRetryMessageRoute.input.parse(rawInput)
      const result = input.attachmentFallbackPolicy
        ? await deps.turn.retryMessage(input.sessionId, input.messageId, {
            attachmentFallbackPolicy: input.attachmentFallbackPolicy
          })
        : await deps.turn.retryMessage(input.sessionId, input.messageId)
      const accepted = result.attachmentPreparation?.status !== 'needs_user_action'
      return sessionsRetryMessageRoute.output.parse({
        retried: accepted,
        accepted,
        ...(result.attachmentPreparation
          ? { attachmentPreparation: result.attachmentPreparation }
          : {})
      })
    }),
    routeEntry(sessionsDeleteMessageRoute, async (rawInput) => {
      const input = sessionsDeleteMessageRoute.input.parse(rawInput)
      await deps.turn.deleteMessage(input.sessionId, input.messageId)
      return sessionsDeleteMessageRoute.output.parse({ deleted: true })
    }),
    routeEntry(sessionsEditUserMessageRoute, async (rawInput) => {
      const input = sessionsEditUserMessageRoute.input.parse(rawInput)
      return sessionsEditUserMessageRoute.output.parse({
        message: await deps.turn.editUserMessage(
          input.sessionId,
          input.messageId,
          input.text,
          input.inlineItems
        )
      })
    }),
    routeEntry(sessionsForkRoute, async (rawInput) => {
      const input = sessionsForkRoute.input.parse(rawInput)
      return sessionsForkRoute.output.parse({
        session: await deps.lifecycle.forkSession(
          input.sourceSessionId,
          input.targetMessageId,
          input.newTitle
        )
      })
    }),
    routeEntry(sessionsSearchHistoryRoute, async (rawInput) => {
      const input = sessionsSearchHistoryRoute.input.parse(rawInput)
      return sessionsSearchHistoryRoute.output.parse({
        hits: await deps.historySearch.search(input.query, input.options)
      })
    }),
    routeEntry(sessionsGetSearchResultsRoute, async (rawInput) => {
      const input = sessionsGetSearchResultsRoute.input.parse(rawInput)
      return sessionsGetSearchResultsRoute.output.parse({
        results: await deps.projection.getSearchResults(input.messageId, input.searchId)
      })
    }),
    routeEntry(sessionsGetTapeContextRoute, async (rawInput) => {
      const input = sessionsGetTapeContextRoute.input.parse(rawInput)
      return sessionsGetTapeContextRoute.output.parse({
        context: await deps.projection.getTapeContext(
          input.sessionId,
          input.entryIds,
          input.options
        )
      })
    }),
    routeEntry(sessionsListTapeInspectorPageRoute, async (rawInput) => {
      const input = sessionsListTapeInspectorPageRoute.input.parse(rawInput)
      return sessionsListTapeInspectorPageRoute.output.parse(
        await deps.projection.listTapeInspectorPage(input)
      )
    }),
    routeEntry(sessionsListTapeInspectorEvidenceRoute, async (rawInput) => {
      const input = sessionsListTapeInspectorEvidenceRoute.input.parse(rawInput)
      return sessionsListTapeInspectorEvidenceRoute.output.parse(
        await deps.projection.listTapeInspectorEvidence(input)
      )
    }),
    routeEntry(sessionsResolveTapeInspectorEvidenceEntriesRoute, async (rawInput) => {
      const input = sessionsResolveTapeInspectorEvidenceEntriesRoute.input.parse(rawInput)
      return sessionsResolveTapeInspectorEvidenceEntriesRoute.output.parse(
        await deps.projection.resolveTapeInspectorEvidenceEntries(input)
      )
    }),
    routeEntry(sessionsGetTapeInspectorRecordDetailRoute, async (rawInput) => {
      const input = sessionsGetTapeInspectorRecordDetailRoute.input.parse(rawInput)
      return sessionsGetTapeInspectorRecordDetailRoute.output.parse(
        await deps.projection.getTapeInspectorRecordDetail(input)
      )
    }),
    routeEntry(sessionsExportTapeInspectorSupportTraceRoute, async (rawInput) => {
      const input = sessionsExportTapeInspectorSupportTraceRoute.input.parse(rawInput)
      return sessionsExportTapeInspectorSupportTraceRoute.output.parse(
        await deps.projection.exportTapeInspectorSupportTrace(input)
      )
    }),
    routeEntry(sessionsSubscribeTapeInspectorHeadRoute, async (rawInput, context) => {
      const input = sessionsSubscribeTapeInspectorHeadRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      deps.projection.requireSession(input.sessionId)
      return sessionsSubscribeTapeInspectorHeadRoute.output.parse({
        subscribed: true,
        ...deps.tapeInspectorHeadWatcher.subscribe({
          ...input,
          webContentsId: caller.webContentsId
        })
      })
    }),
    routeEntry(sessionsUnsubscribeTapeInspectorHeadRoute, async (rawInput, context) => {
      const input = sessionsUnsubscribeTapeInspectorHeadRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      deps.tapeInspectorHeadWatcher.unsubscribe({
        ...input,
        webContentsId: caller.webContentsId
      })
      return sessionsUnsubscribeTapeInspectorHeadRoute.output.parse({ unsubscribed: true })
    }),
    routeEntry(sessionsListMessageTracesRoute, async (rawInput) => {
      const input = sessionsListMessageTracesRoute.input.parse(rawInput)
      const traces = await deps.projection.listMessageTraces(input.messageId)
      const manifests = await deps.projection.listMessageViewManifests(input.messageId)
      const nestedExecutions = await deps.projection.listNestedExecutionAudit(input.messageId)
      return sessionsListMessageTracesRoute.output.parse({
        traces,
        manifests,
        nestedExecutions
      })
    }),
    routeEntry(sessionsTranslateTextRoute, async (rawInput) => {
      const input = sessionsTranslateTextRoute.input.parse(rawInput)
      return sessionsTranslateTextRoute.output.parse({
        text: await deps.translation.translate(input.text, input.locale, input.agentId)
      })
    }),
    routeEntry(sessionsGetAgentsRoute, async (rawInput) => {
      sessionsGetAgentsRoute.input.parse(rawInput)
      return sessionsGetAgentsRoute.output.parse({
        agents: await listAvailableAgents(deps.agentSettings)
      })
    }),
    routeEntry(sessionsGetUsageDashboardRoute, async (rawInput) => {
      sessionsGetUsageDashboardRoute.input.parse(rawInput)
      return sessionsGetUsageDashboardRoute.output.parse({
        dashboard: await deps.usageStats.getDashboard()
      })
    }),
    routeEntry(sessionsRenameRoute, async (rawInput) => {
      const input = sessionsRenameRoute.input.parse(rawInput)
      return sessionsRenameRoute.output.parse({
        session: await deps.projection.renameSession(input.sessionId, input.title)
      })
    }),
    routeEntry(sessionsTogglePinnedRoute, async (rawInput) => {
      const input = sessionsTogglePinnedRoute.input.parse(rawInput)
      return sessionsTogglePinnedRoute.output.parse({
        session: await deps.projection.toggleSessionPinned(input.sessionId, input.pinned)
      })
    }),
    routeEntry(sessionsClearMessagesRoute, async (rawInput) => {
      const input = sessionsClearMessagesRoute.input.parse(rawInput)
      await deps.turn.clearSessionMessages(input.sessionId)
      return sessionsClearMessagesRoute.output.parse({ cleared: true })
    }),
    routeEntry(sessionsCompactRoute, async (rawInput) => {
      const input = sessionsCompactRoute.input.parse(rawInput)
      return sessionsCompactRoute.output.parse(await deps.turn.compactSession(input.sessionId))
    }),
    routeEntry(sessionsGetCompactionSnapshotRoute, async (rawInput) => {
      const input = sessionsGetCompactionSnapshotRoute.input.parse(rawInput)
      return sessionsGetCompactionSnapshotRoute.output.parse(
        await deps.turn.getSessionCompactionSnapshot(input.sessionId)
      )
    }),
    routeEntry(sessionsGetContextOccupancyRoute, async (rawInput) => {
      const input = sessionsGetContextOccupancyRoute.input.parse(rawInput)
      return sessionsGetContextOccupancyRoute.output.parse(
        await deps.turn.getSessionContextOccupancy(input.sessionId)
      )
    }),
    routeEntry(sessionsExportRoute, async (rawInput) => {
      const input = sessionsExportRoute.input.parse(rawInput)
      return sessionsExportRoute.output.parse(
        await deps.exportService.export(input.sessionId, input.format)
      )
    }),
    routeEntry(sessionsExportToObsidianRoute, async (rawInput) => {
      const input = sessionsExportToObsidianRoute.input.parse(rawInput)
      return sessionsExportToObsidianRoute.output.parse(
        await deps.exportService.exportToObsidian(input.sessionId, {
          chooseVault: input.chooseVault
        })
      )
    }),
    routeEntry(sessionsDeleteRoute, async (rawInput) => {
      const input = sessionsDeleteRoute.input.parse(rawInput)
      await deps.lifecycle.deleteSession(input.sessionId)
      return sessionsDeleteRoute.output.parse({ deleted: true })
    }),
    routeEntry(sessionsGetAgentTransferImpactRoute, async (rawInput) => {
      const input = sessionsGetAgentTransferImpactRoute.input.parse(rawInput)
      return sessionsGetAgentTransferImpactRoute.output.parse({
        impact: await deps.assignment.getAgentTransferImpact(input.agentId)
      })
    }),
    routeEntry(sessionsMoveAgentSessionsRoute, async (rawInput) => {
      const input = sessionsMoveAgentSessionsRoute.input.parse(rawInput)
      return sessionsMoveAgentSessionsRoute.output.parse(
        await deps.assignment.moveAgentSessions(input.fromAgentId, input.toAgentId)
      )
    }),
    routeEntry(sessionsDeleteAgentSessionsRoute, async (rawInput) => {
      const input = sessionsDeleteAgentSessionsRoute.input.parse(rawInput)
      return sessionsDeleteAgentSessionsRoute.output.parse({
        deletedSessionIds: await deps.assignment.deleteAgentSessions(input.agentId)
      })
    }),
    routeEntry(sessionsMoveToAgentRoute, async (rawInput) => {
      const input = sessionsMoveToAgentRoute.input.parse(rawInput)
      return sessionsMoveToAgentRoute.output.parse({
        session: await deps.assignment.moveSessionToAgent(input.sessionId, input.toAgentId)
      })
    }),
    routeEntry(sessionsGetAcpSessionCommandsRoute, async (rawInput) => {
      const input = sessionsGetAcpSessionCommandsRoute.input.parse(rawInput)
      return sessionsGetAcpSessionCommandsRoute.output.parse({
        commands: await deps.assignment.getAcpSessionCommands(input.sessionId)
      })
    }),
    routeEntry(sessionsGetAcpSessionConfigOptionsRoute, async (rawInput) => {
      const input = sessionsGetAcpSessionConfigOptionsRoute.input.parse(rawInput)
      return sessionsGetAcpSessionConfigOptionsRoute.output.parse({
        state: await deps.assignment.getAcpSessionConfigOptions(input.sessionId)
      })
    }),
    routeEntry(sessionsSetAcpSessionConfigOptionRoute, async (rawInput) => {
      const input = sessionsSetAcpSessionConfigOptionRoute.input.parse(rawInput)
      return sessionsSetAcpSessionConfigOptionRoute.output.parse({
        state: await deps.assignment.setAcpSessionConfigOption(
          input.sessionId,
          input.configId,
          input.value
        )
      })
    }),
    routeEntry(sessionsGetPermissionModeRoute, async (rawInput) => {
      const input = sessionsGetPermissionModeRoute.input.parse(rawInput)
      return sessionsGetPermissionModeRoute.output.parse({
        mode: await deps.assignment.getPermissionMode(input.sessionId)
      })
    }),
    routeEntry(sessionsSetPermissionModeRoute, async (rawInput) => {
      const input = sessionsSetPermissionModeRoute.input.parse(rawInput)
      await deps.assignment.setPermissionMode(input.sessionId, input.mode)
      return sessionsSetPermissionModeRoute.output.parse({ updated: true })
    }),
    routeEntry(sessionsSetModelRoute, async (rawInput) => {
      const input = sessionsSetModelRoute.input.parse(rawInput)
      return sessionsSetModelRoute.output.parse({
        session: await deps.assignment.setSessionModel(
          input.sessionId,
          input.providerId,
          input.modelId
        )
      })
    }),
    routeEntry(sessionsSetToolModeRoute, async (rawInput) => {
      const input = sessionsSetToolModeRoute.input.parse(rawInput)
      return sessionsSetToolModeRoute.output.parse({
        session: await deps.assignment.setSessionToolMode(input.sessionId, input.override)
      })
    }),
    routeEntry(sessionsSetProjectDirRoute, async (rawInput) => {
      const input = sessionsSetProjectDirRoute.input.parse(rawInput)
      return sessionsSetProjectDirRoute.output.parse({
        session: await deps.assignment.setSessionProjectDir(input.sessionId, input.projectDir)
      })
    }),
    routeEntry(sessionsGetGenerationSettingsRoute, async (rawInput) => {
      const input = sessionsGetGenerationSettingsRoute.input.parse(rawInput)
      return sessionsGetGenerationSettingsRoute.output.parse({
        settings: await deps.assignment.getSessionGenerationSettings(input.sessionId)
      })
    }),
    routeEntry(sessionsGetDisabledAgentToolsRoute, async (rawInput) => {
      const input = sessionsGetDisabledAgentToolsRoute.input.parse(rawInput)
      return sessionsGetDisabledAgentToolsRoute.output.parse({
        disabledAgentTools: await deps.assignment.getSessionDisabledAgentTools(input.sessionId)
      })
    }),
    routeEntry(sessionsUpdateDisabledAgentToolsRoute, async (rawInput) => {
      const input = sessionsUpdateDisabledAgentToolsRoute.input.parse(rawInput)
      return sessionsUpdateDisabledAgentToolsRoute.output.parse({
        disabledAgentTools: await deps.assignment.updateSessionDisabledAgentTools(
          input.sessionId,
          input.disabledAgentTools
        )
      })
    }),
    routeEntry(sessionsUpdateGenerationSettingsRoute, async (rawInput) => {
      const input = sessionsUpdateGenerationSettingsRoute.input.parse(rawInput)
      return sessionsUpdateGenerationSettingsRoute.output.parse({
        settings: await deps.assignment.updateSessionGenerationSettings(
          input.sessionId,
          input.settings
        )
      })
    }),
    routeEntry(chatSendMessageRoute, async (rawInput, context) => {
      const input = chatSendMessageRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      return chatSendMessageRoute.output.parse(
        await withSubmissionCancellation(caller.webContentsId, input.submissionId, async (signal) =>
          signal
            ? await chatService.sendMessage(input.sessionId, input.content, {
                signal,
                submissionId: input.submissionId
              })
            : await chatService.sendMessage(input.sessionId, input.content)
        )
      )
    }),
    routeEntry(chatSteerActiveTurnRoute, async (rawInput, context) => {
      const input = chatSteerActiveTurnRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      return chatSteerActiveTurnRoute.output.parse(
        await withSubmissionCancellation(caller.webContentsId, input.submissionId, async (signal) =>
          signal
            ? await chatService.steerActiveTurn(input.sessionId, input.content, { signal })
            : await chatService.steerActiveTurn(input.sessionId, input.content)
        )
      )
    }),
    routeEntry(chatCancelSubmissionRoute, async (rawInput, context) => {
      const input = chatCancelSubmissionRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      return chatCancelSubmissionRoute.output.parse({
        cancelled: submissionCancellations.cancel(caller.webContentsId, input.submissionId)
      })
    }),
    routeEntry(chatStopStreamRoute, async (rawInput) => {
      const input = chatStopStreamRoute.input.parse(rawInput)
      return chatStopStreamRoute.output.parse(await chatService.stopStream(input))
    }),
    routeEntry(chatRespondToolInteractionRoute, async (rawInput) => {
      const input = chatRespondToolInteractionRoute.input.parse(rawInput)
      return chatRespondToolInteractionRoute.output.parse(
        await chatService.respondToolInteraction(input)
      )
    }),
    routeEntry(chatDismissToolInteractionRoute, async (rawInput) => {
      const input = chatDismissToolInteractionRoute.input.parse(rawInput)
      return chatDismissToolInteractionRoute.output.parse(
        await chatService.dismissToolInteraction(input)
      )
    })
  ])
}

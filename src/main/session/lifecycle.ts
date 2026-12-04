import logger from '@shared/logger'
import { toAppSessionId, type AppSessionId } from '@/agent/shared/agentSessionIds'
import { normalizeCreateSessionInput } from '@/agent/shared/agentSessionNormalization'
import type {
  CreateDetachedSessionInput,
  CreateSessionInput,
  DeepChatSubagentMeta,
  PermissionMode,
  SessionGenerationSettings,
  SessionRecord,
  SessionWithState
} from '@shared/types/agent-interface'
import type {
  SessionAssignmentPolicyPort,
  SessionAssignmentWorkdirPort,
  SessionInitialTurnPort,
  SessionLifecycleCreateResult,
  SessionLifecycleDeletionPort,
  SessionLifecycleDesktopPort,
  SessionLifecyclePort,
  SessionLifecycleProjectionPort,
  SessionLifecycleRuntimeConfig,
  SessionLifecycleRuntimePort,
  SessionLifecycleSkillPort,
  SessionLifecycleStorePort,
  SessionLifecyclePermissionPort,
  SessionLifecycleSubagentInput,
  SessionLifecycleTranscriptPort,
  ResolvedSessionAssignment,
  ResolvedSubagentAssignment
} from './contracts'
import { isAcpAuthenticationRequiredError } from '@/agent/acp/runtime/acpAuthentication'
import type { EnsureAcpDraftResult } from './contracts'
import type { AgentLifecycleGatePort } from '@/agent/lifecycleGate'
import { LiveDelegationSubagentContextSchema } from '@shared/orchestration/liveDelegation'
import {
  DEFAULT_ORCHESTRATION_POLICY,
  normalizeOrchestrationPolicy
} from '@shared/orchestration/policy'
import type { SessionDeletionGatePort } from './deletionGate'

const SUBAGENT_SESSION_INIT_MAX_ATTEMPTS = 2

export interface SessionLifecycleDependencies {
  sessions: SessionLifecycleStorePort
  runtime: SessionLifecycleRuntimePort
  transcript: SessionLifecycleTranscriptPort
  skills: SessionLifecycleSkillPort
  assignmentPolicy: SessionAssignmentPolicyPort
  workdir: SessionAssignmentWorkdirPort
  initialTurn: SessionInitialTurnPort
  hasAdmittedOrUnresolvedInput(sessionId: string): boolean
  projection: SessionLifecycleProjectionPort
  desktop: SessionLifecycleDesktopPort
  deletion: SessionLifecycleDeletionPort
  deletionGate: SessionDeletionGatePort
  forkAcpSession?(sourceId: string, targetId: string, messageId: string): Promise<void>
  permissions?: SessionLifecyclePermissionPort
  agentLifecycle: AgentLifecycleGatePort
  onRendererDestroyed?(webContentsId: number, callback: () => void): () => void
}

export class SessionLifecycle implements SessionLifecyclePort {
  private readonly draftOwners = new Map<string, number>()
  private readonly draftRendererListeners = new Map<number, () => void>()

  constructor(private readonly dependencies: SessionLifecycleDependencies) {}

  async createDraftSession(
    agentId: string,
    projectDir: string | null,
    webContentsId: number
  ): Promise<string> {
    const canonicalAgentId = this.dependencies.assignmentPolicy.resolveDraftAgent(agentId)
    return await this.dependencies.agentLifecycle.runWithAgentOperation(
      canonicalAgentId,
      async () => {
        const reusable = await this.findReusableDraftSession(
          canonicalAgentId,
          projectDir,
          webContentsId
        )
        if (reusable) return reusable.id
        const sessionId = this.dependencies.sessions.create(
          canonicalAgentId,
          'New Chat',
          projectDir,
          {
            isDraft: true
          }
        )
        this.registerDraftOwner(sessionId, webContentsId)
        return sessionId
      }
    )
  }

  ownsDraftSession(sessionId: string, webContentsId: number): boolean {
    return this.draftOwners.get(sessionId) === webContentsId
  }

  private registerDraftOwner(sessionId: string, webContentsId: number): void {
    this.draftOwners.set(sessionId, webContentsId)
    if (this.draftRendererListeners.has(webContentsId)) return
    const unsubscribe =
      this.dependencies.onRendererDestroyed?.(webContentsId, () => {
        for (const [id, owner] of this.draftOwners) {
          if (owner !== webContentsId) continue
          void this.discardDraftSession(id, owner).catch((error) => {
            console.warn(`[SessionLifecycle] Failed to discard renderer draft ${id}:`, error)
          })
        }
      }) ?? (() => {})
    this.draftRendererListeners.set(webContentsId, unsubscribe)
  }

  private releaseDraftOwner(sessionId: string): void {
    const owner = this.draftOwners.get(sessionId)
    this.draftOwners.delete(sessionId)
    if (owner !== undefined && ![...this.draftOwners.values()].includes(owner)) {
      this.draftRendererListeners.get(owner)?.()
      this.draftRendererListeners.delete(owner)
    }
  }

  async discardDraftSession(sessionId: string, webContentsId: number): Promise<boolean> {
    return await this.dependencies.workdir.runWithSessionOperationGate(sessionId, async () => {
      if (!this.ownsDraftSession(sessionId, webContentsId)) return false
      const record = this.dependencies.sessions.get(sessionId)
      if (!record?.isDraft || (await this.dependencies.transcript.hasMessages(sessionId))) {
        this.releaseDraftOwner(sessionId)
        return false
      }
      await this.dependencies.deletion.deleteSessionTree(sessionId)
      this.releaseDraftOwner(sessionId)
      return true
    })
  }

  async createSession(
    input: CreateSessionInput,
    webContentsId: number,
    options?: { signal?: AbortSignal }
  ): Promise<SessionLifecycleCreateResult> {
    const assignment = await this.dependencies.assignmentPolicy.resolveCreateAssignment({
      agentId: input.agentId || 'deepchat',
      providerId: input.providerId,
      modelId: input.modelId,
      projectDir: input.projectDir,
      permissionMode: input.permissionMode,
      generationSettings: input.generationSettings,
      disabledAgentTools: input.disabledAgentTools,
      toolModeOverride: input.toolModeOverride,
      preserveExplicitNullProjectDir: true
    })
    options?.signal?.throwIfAborted()
    const create = () =>
      this.dependencies.agentLifecycle.runWithAgentOperation(
        assignment.agentId,
        async () =>
          await this.createSessionUnderLifecycleGate(input, webContentsId, options, assignment)
      )
    const draftSessionId = input.draftSessionId
    if (!draftSessionId) return await create()
    return await this.dependencies.workdir.runWithSessionOperationGate(draftSessionId, async () => {
      const draft = this.dependencies.sessions.get(draftSessionId)
      if (
        !this.ownsDraftSession(draftSessionId, webContentsId) ||
        !draft?.isDraft ||
        draft.agentId !== assignment.agentId ||
        assignment.agentType !== 'deepchat' ||
        (await this.dependencies.transcript.hasMessages(draftSessionId))
      )
        throw new Error('Draft session is unavailable for this renderer and agent.')
      try {
        const result = await create()
        this.releaseDraftOwner(draftSessionId)
        return result
      } catch (error) {
        // Revert to a draft only when the initial input could not have been admitted.
        if (!(await this.hasInitialTurnInput(draftSessionId))) {
          this.dependencies.sessions.update(draftSessionId, { isDraft: true, title: 'New Chat' })
          if (this.dependencies.desktop.getActiveId(webContentsId) === draftSessionId) {
            this.dependencies.desktop.unbind(webContentsId)
          }
          this.dependencies.projection.notify({ sessionIds: [draftSessionId], reason: 'updated' })
        } else {
          this.releaseDraftOwner(draftSessionId)
        }
        throw error
      }
    })
  }

  private async createSessionUnderLifecycleGate(
    input: CreateSessionInput,
    webContentsId: number,
    options: { signal?: AbortSignal } | undefined,
    assignment: ResolvedSessionAssignment
  ): Promise<SessionLifecycleCreateResult> {
    const { agentId, providerId, modelId, projectDir } = assignment
    logger.info(`[SessionLifecycle] createSession agent=${agentId} webContentsId=${webContentsId}`)
    const normalizedInput = normalizeCreateSessionInput(input)
    logger.info(`[SessionLifecycle] resolved provider=${providerId} model=${modelId}`)

    const title = normalizedInput.text.slice(0, 50) || 'New Chat'
    const sessionId = await this.createInitializedRegularSession(
      title,
      input,
      assignment,
      options?.signal,
      input.draftSessionId
    )
    logger.info(`[SessionLifecycle] session created id=${sessionId}`)
    logger.info('[SessionLifecycle] agent.initSession done')

    this.dependencies.desktop.bind(webContentsId, sessionId)
    this.dependencies.projection.notify({
      sessionIds: [sessionId],
      reason: 'created',
      activeSessionId: sessionId,
      webContentsId
    })

    let createdSession: SessionWithState | undefined
    try {
      const result = await this.materializeCreatedSession(sessionId, assignment)
      options?.signal?.throwIfAborted()
      createdSession = result

      const initialTurn = await this.dependencies.initialTurn.startInitialTurn({
        sessionId,
        content: normalizedInput,
        projectDir,
        initialTitle: title,
        fallbackProviderId: providerId,
        fallbackModelId: modelId,
        ...(options?.signal ? { signal: options.signal } : {})
      })
      return { ...result, ...(initialTurn ? { initialTurn } : {}) }
    } catch (error) {
      const preserve = await this.hasInitialTurnInput(sessionId)
      // A lost first-turn acknowledgement must not make the caller create another session.
      if (createdSession && preserve) {
        logger.warn('[SessionLifecycle] Could not confirm initial turn', { sessionId, error })
        return { ...createdSession, initialTurnUnconfirmed: true }
      }
      if (!input.draftSessionId && !preserve) {
        await this.cleanupFailedNewSession(sessionId, webContentsId)
      }
      throw error
    }
  }

  async createDetachedSession(input: CreateDetachedSessionInput): Promise<SessionWithState> {
    const assignment = await this.dependencies.assignmentPolicy.resolveCreateAssignment({
      agentId: input.agentId?.trim() || 'deepchat',
      providerId: input.providerId,
      modelId: input.modelId,
      projectDir: input.projectDir,
      permissionMode: input.permissionMode,
      generationSettings: input.generationSettings,
      disabledAgentTools: input.disabledAgentTools,
      toolModeOverride: input.toolModeOverride,
      preserveExplicitNullProjectDir: false
    })
    return await this.dependencies.agentLifecycle.runWithAgentOperation(
      assignment.agentId,
      async () => await this.createDetachedSessionUnderLifecycleGate(input, assignment)
    )
  }

  private async createDetachedSessionUnderLifecycleGate(
    input: CreateDetachedSessionInput,
    assignment: ResolvedSessionAssignment
  ): Promise<SessionWithState> {
    const title = input.title?.trim() || 'New Chat'
    const sessionId = await this.createInitializedRegularSession(title, input, assignment)

    if (input.activeSkills && input.activeSkills.length > 0) {
      await this.dependencies.skills.setActiveSkills(sessionId, input.activeSkills)
    }
    this.dependencies.projection.notify({ sessionIds: [sessionId], reason: 'created' })

    return await this.materializeCreatedSession(sessionId, assignment)
  }

  private async createInitializedRegularSession(
    title: string,
    input: Pick<CreateDetachedSessionInput, 'orchestrationPolicy' | 'metadata'>,
    assignment: ResolvedSessionAssignment,
    signal?: AbortSignal,
    draftSessionId?: string
  ): Promise<AppSessionId> {
    const {
      agentId,
      providerId,
      modelId,
      projectDir,
      permissionMode,
      generationSettings,
      disabledAgentTools
    } = assignment
    const orchestrationPolicy =
      assignment.agentType === 'deepchat'
        ? normalizeOrchestrationPolicy(input.orchestrationPolicy)
        : DEFAULT_ORCHESTRATION_POLICY

    const sessionOptions = {
      isDraft: false,
      disabledAgentTools,
      orchestrationPolicy,
      toolModeOverride: assignment.toolModeOverride,
      metadata: input.metadata ?? null
    }
    const sessionId = draftSessionId
      ? toAppSessionId(draftSessionId)
      : this.dependencies.sessions.create(agentId, title, projectDir, sessionOptions)
    if (draftSessionId) {
      this.dependencies.sessions.update(sessionId, {
        title,
        projectDir,
        isDraft: false,
        orchestrationPolicy,
        toolModeOverride: sessionOptions.toolModeOverride
      })
      this.dependencies.sessions.updateDisabledAgentTools(sessionId, disabledAgentTools)
    }
    try {
      signal?.throwIfAborted()
      await this.initializeSessionRuntime(sessionId, {
        agentId,
        providerId,
        modelId,
        projectDir,
        permissionMode,
        generationSettings
      })
      signal?.throwIfAborted()
    } catch (error) {
      if (draftSessionId) {
        try {
          await this.dependencies.runtime.resolveSession(sessionId).close()
        } catch (cleanupError) {
          console.warn(
            `[SessionLifecycle] Failed to close draft runtime ${sessionId}:`,
            cleanupError
          )
        }
      } else {
        await this.cleanupFailedSessionInitialization(sessionId, providerId)
      }
      throw error
    }
    return sessionId
  }

  private async materializeCreatedSession(
    sessionId: AppSessionId,
    assignment: ResolvedSessionAssignment
  ): Promise<SessionWithState> {
    const state = await this.dependencies.runtime.resolveSession(sessionId).snapshot()
    const record = this.dependencies.sessions.get(sessionId)
    if (!record) throw new Error(`Session not found after creation: ${sessionId}`)
    return {
      ...record,
      status: state?.status ?? 'idle',
      providerId: state?.providerId ?? assignment.providerId,
      modelId: state?.modelId ?? assignment.modelId
    }
  }

  async createSubagentSession(input: SessionLifecycleSubagentInput): Promise<SessionWithState> {
    const parentSessionId = input.parentSessionId?.trim()
    if (!parentSessionId) throw new Error('Subagent session requires a parentSessionId.')

    return await this.dependencies.deletionGate.runWithSessionOperation(
      parentSessionId,
      async () => {
        if (!this.dependencies.sessions.get(parentSessionId)) {
          throw new Error(`Subagent parent Session does not exist: ${parentSessionId}`)
        }
        return await this.createSubagentSessionUnderParentGate(input)
      }
    )
  }

  private async createSubagentSessionUnderParentGate(
    input: SessionLifecycleSubagentInput
  ): Promise<SessionWithState> {
    const agentId = input.agentId?.trim()
    if (!agentId) throw new Error('Subagent session requires an agentId.')
    const projectDir = input.projectDir?.trim() || null
    const runtimeConfig = await this.dependencies.assignmentPolicy.resolveSubagentAssignment({
      agentId,
      parentAgentId: input.parentAgentId,
      targetAgentId: input.targetAgentId,
      projectDir,
      providerId: input.providerId,
      modelId: input.modelId,
      permissionMode: input.permissionMode,
      generationSettings: input.generationSettings,
      disabledAgentTools: input.disabledAgentTools,
      activeSkills: input.activeSkills,
      toolModeOverride: input.toolModeOverride,
      preserveExecutionConfig: input.preserveExecutionConfig
    })
    return await this.dependencies.agentLifecycle.runWithAgentOperation(
      runtimeConfig.agentId,
      async () => await this.createSubagentSessionUnderLifecycleGate(input, runtimeConfig)
    )
  }

  private async createSubagentSessionUnderLifecycleGate(
    input: SessionLifecycleSubagentInput,
    runtimeConfig: ResolvedSubagentAssignment
  ): Promise<SessionWithState> {
    const parentSessionId = input.parentSessionId?.trim()
    if (!parentSessionId) throw new Error('Subagent session requires a parentSessionId.')

    const slotId = input.slotId?.trim()
    if (!slotId) throw new Error('Subagent session requires a slotId.')

    const displayName = input.displayName?.trim() || 'Subagent'
    const projectDir = input.projectDir?.trim() || null
    const liveDelegationContext =
      input.liveDelegationContext === undefined
        ? undefined
        : LiveDelegationSubagentContextSchema.parse(input.liveDelegationContext)
    const subagentMeta: DeepChatSubagentMeta = {
      slotId,
      displayName,
      targetAgentId: runtimeConfig.targetAgentId || null,
      ...(liveDelegationContext ? { liveDelegation: liveDelegationContext } : {})
    }
    let lastError: unknown = null

    for (let attempt = 1; attempt <= SUBAGENT_SESSION_INIT_MAX_ATTEMPTS; attempt += 1) {
      const sessionId = this.dependencies.sessions.create(
        runtimeConfig.agentId,
        displayName,
        projectDir,
        {
          isDraft: false,
          disabledAgentTools: runtimeConfig.disabledAgentTools,
          orchestrationPolicy: DEFAULT_ORCHESTRATION_POLICY,
          toolModeOverride: runtimeConfig.toolModeOverride,
          sessionKind: 'subagent',
          parentSessionId,
          subagentMeta
        }
      )

      try {
        await this.initializeSessionRuntime(sessionId, {
          agentId: runtimeConfig.agentId,
          providerId: runtimeConfig.providerId,
          modelId: runtimeConfig.modelId,
          projectDir,
          permissionMode: runtimeConfig.permissionMode,
          generationSettings: runtimeConfig.generationSettings
        })
        if (runtimeConfig.activeSkills.length > 0) {
          await this.dependencies.skills.setActiveSkills(sessionId, runtimeConfig.activeSkills)
        }
        const parentAgentId = input.parentAgentId?.trim()
        if (parentAgentId && runtimeConfig.agentId === parentAgentId) {
          // Only self-target children share the parent's trust boundary.
          this.dependencies.permissions?.cloneSessionPermissions?.(parentSessionId, sessionId)
        }
        if (!this.dependencies.sessions.get(sessionId)) {
          throw new Error(`Subagent session not found after creation: ${sessionId}`)
        }

        const session = await this.dependencies.projection.materializeRequired(sessionId)
        this.dependencies.projection.notify({ sessionIds: [session.id], reason: 'created' })
        return session
      } catch (error) {
        lastError = error
        await this.cleanupFailedSessionInitialization(sessionId, runtimeConfig.providerId)
        if (attempt >= SUBAGENT_SESSION_INIT_MAX_ATTEMPTS) throw error

        console.warn(
          `[SessionLifecycle] Retrying subagent session initialization (${attempt}/${SUBAGENT_SESSION_INIT_MAX_ATTEMPTS - 1} retry used) for agent=${runtimeConfig.agentId} slot=${slotId}:`,
          error
        )
      }
    }

    throw lastError instanceof Error
      ? lastError
      : new Error(`Failed to create subagent session for slot ${slotId}.`)
  }

  async ensureAcpDraftSession(
    input: {
      agentId: string
      projectDir: string
      permissionMode?: PermissionMode
    },
    webContentsId?: number
  ): Promise<EnsureAcpDraftResult> {
    const agentId = input.agentId?.trim()
    if (!agentId) throw new Error('ACP draft session requires an agentId.')

    const projectDir = input.projectDir?.trim()
    if (!projectDir) throw new Error('ACP draft session requires a non-empty projectDir.')

    const { agentId: canonicalAgentId, permissionMode } =
      this.dependencies.assignmentPolicy.resolveAcpDraftAssignment(agentId, input.permissionMode)
    let record = await this.findReusableDraftSession(canonicalAgentId, projectDir, webContentsId)
    let createdDraftSession = false
    if (!record) {
      const sessionId = this.dependencies.sessions.create(
        canonicalAgentId,
        'New Chat',
        projectDir,
        { isDraft: true }
      )
      if (webContentsId !== undefined) this.registerDraftOwner(sessionId, webContentsId)
      try {
        await this.ensureSessionRuntimeInitialized(sessionId, {
          agentId: canonicalAgentId,
          providerId: 'acp',
          modelId: canonicalAgentId,
          projectDir,
          permissionMode
        })
      } catch (error) {
        this.releaseDraftOwner(sessionId)
        await this.cleanupFailedSessionInitialization(sessionId, 'acp')
        throw error
      }
      record = this.dependencies.sessions.get(sessionId)
      if (!record) throw new Error(`Failed to read created ACP draft session: ${sessionId}`)
      createdDraftSession = true
    } else {
      await this.ensureSessionRuntimeInitialized(record.id, {
        agentId: canonicalAgentId,
        providerId: 'acp',
        modelId: canonicalAgentId,
        projectDir,
        permissionMode
      })
    }

    try {
      await this.dependencies.workdir.prepareDirectAcpSession(record.id)
    } catch (error) {
      if (!isAcpAuthenticationRequiredError(error)) throw error
      this.dependencies.projection.notify({
        sessionIds: [record.id],
        reason: createdDraftSession ? 'created' : 'updated'
      })
      return {
        status: 'auth_required',
        session: {
          ...record,
          status: 'error',
          providerId: 'acp',
          modelId: canonicalAgentId
        },
        challenge: error.challenge
      }
    }
    this.dependencies.projection.notify({
      sessionIds: [record.id],
      reason: createdDraftSession ? 'created' : 'updated'
    })
    const state = await this.dependencies.runtime
      .resolveSession(toAppSessionId(record.id))
      .snapshot()
    return {
      status: 'ready',
      session: {
        ...record,
        status: state?.status ?? 'idle',
        providerId: state?.providerId ?? 'acp',
        modelId: state?.modelId ?? canonicalAgentId
      }
    }
  }

  async forkSession(
    sourceSessionId: string,
    targetMessageId: string,
    newTitle?: string
  ): Promise<SessionWithState> {
    const sourceSession = this.dependencies.sessions.get(sourceSessionId)
    if (!sourceSession) throw new Error(`Session not found: ${sourceSessionId}`)
    return await this.dependencies.agentLifecycle.runWithAgentOperation(
      sourceSession.agentId,
      async () => await this.forkSessionUnderLifecycleGate(sourceSession, targetMessageId, newTitle)
    )
  }

  private async forkSessionUnderLifecycleGate(
    sourceSession: SessionRecord,
    targetMessageId: string,
    newTitle?: string
  ): Promise<SessionWithState> {
    const sourceSessionId = sourceSession.id
    const sourceRuntime = this.dependencies.runtime.resolveSession(toAppSessionId(sourceSessionId))
    const sourceState = await sourceRuntime.snapshot()
    if (!sourceState) throw new Error(`Session state not found: ${sourceSessionId}`)
    let forkGenerationSettings: Partial<SessionGenerationSettings> | undefined
    if (sourceRuntime.getForkGenerationSettings) {
      forkGenerationSettings = (await sourceRuntime.getForkGenerationSettings()) ?? undefined
    } else {
      const generationSettings = await sourceRuntime.getGenerationSettings()
      forkGenerationSettings = generationSettings
        ? {
            ...generationSettings,
            // Copy the source's absence of overrides, not the model's current defaults.
            thinkingBudget: generationSettings.thinkingBudget,
            reasoningEffort: generationSettings.reasoningEffort
          }
        : undefined
    }
    const disabledAgentTools = this.dependencies.sessions.getDisabledAgentTools(sourceSessionId)
    const title = this.buildForkTitle(sourceSession.title, newTitle)
    const targetSessionId = this.dependencies.sessions.create(
      sourceSession.agentId,
      title,
      sourceSession.projectDir ?? null,
      {
        isDraft: false,
        disabledAgentTools,
        orchestrationPolicy: sourceSession.orchestrationPolicy,
        toolModeOverride: sourceSession.toolModeOverride
      }
    )

    try {
      await this.initializeSessionRuntime(targetSessionId, {
        agentId: sourceSession.agentId,
        providerId: sourceState.providerId,
        modelId: sourceState.modelId,
        projectDir: sourceSession.projectDir ?? null,
        permissionMode: sourceState.permissionMode,
        generationSettings: forkGenerationSettings
      })
      if (sourceRuntime.kind === 'acp') {
        if (!this.dependencies.forkAcpSession) throw new Error('ACP remote fork is unavailable')
        await this.dependencies.forkAcpSession(sourceSessionId, targetSessionId, targetMessageId)
      } else
        await this.dependencies.transcript.forkSessionFromMessage(
          sourceSessionId,
          targetSessionId,
          targetMessageId
        )
    } catch (error) {
      try {
        await this.dependencies.runtime.resolveSession(targetSessionId).close()
      } catch (cleanupError) {
        console.warn(
          `[SessionLifecycle] Failed to cleanup forked session runtime ${targetSessionId}:`,
          cleanupError
        )
      }
      this.dependencies.sessions.delete(targetSessionId)
      throw error
    }

    this.dependencies.projection.notify({ sessionIds: [targetSessionId], reason: 'created' })
    const record = this.dependencies.sessions.get(targetSessionId)
    if (!record) throw new Error(`Forked session not found: ${targetSessionId}`)
    const targetState = await this.dependencies.runtime.resolveSession(targetSessionId).snapshot()
    return {
      ...record,
      status: targetState?.status ?? 'idle',
      providerId: targetState?.providerId ?? sourceState.providerId,
      modelId: targetState?.modelId ?? sourceState.modelId
    }
  }

  async deleteSession(sessionId: string): Promise<void> {
    const deletedSessionIds = await this.dependencies.deletion.deleteSessionTree(sessionId)
    this.dependencies.projection.notify({ sessionIds: deletedSessionIds, reason: 'deleted' })
  }

  private async findReusableDraftSession(
    agentId: string,
    projectDir: string | null,
    webContentsId?: number
  ): Promise<SessionRecord | null> {
    for (const session of this.dependencies.sessions.list({
      agentId,
      ...(projectDir !== null ? { projectDir } : {})
    })) {
      if (!session.isDraft || session.projectDir !== projectDir) continue
      if (await this.hasSessionMessages(session.id)) continue
      if (webContentsId !== undefined) {
        if (this.draftOwners.has(session.id) && !this.ownsDraftSession(session.id, webContentsId))
          continue
        this.registerDraftOwner(session.id, webContentsId)
      }
      return session
    }
    return null
  }

  private async hasSessionMessages(sessionId: string): Promise<boolean> {
    try {
      return await this.dependencies.transcript.hasMessages(sessionId)
    } catch (error) {
      console.warn(`[SessionLifecycle] Failed to inspect messages for session=${sessionId}:`, error)
      return true
    }
  }

  private async ensureSessionRuntimeInitialized(
    sessionId: string,
    config: SessionLifecycleRuntimeConfig & { projectDir: string }
  ): Promise<void> {
    const runtime = this.dependencies.runtime.resolveSession(toAppSessionId(sessionId))
    if (!(await runtime.isInitialized())) {
      await this.initializeSessionRuntime(sessionId, config)
      return
    }
    const state = await runtime.snapshot()
    if (!state) throw new Error(`Session ${sessionId} not found`)
    if (state.permissionMode && state.permissionMode !== config.permissionMode) {
      await runtime.setPermissionMode(config.permissionMode)
    }
    await this.dependencies.workdir.syncAcpSessionWorkdir(
      config.providerId,
      sessionId,
      config.agentId ?? config.modelId,
      config.projectDir
    )
  }

  private async initializeSessionRuntime(
    sessionId: string,
    config: SessionLifecycleRuntimeConfig
  ): Promise<void> {
    await this.dependencies.runtime.resolveSession(toAppSessionId(sessionId)).initialize(config)
    await this.dependencies.workdir.syncAcpSessionWorkdir(
      config.providerId,
      sessionId,
      config.agentId ?? config.modelId,
      config.projectDir ?? null
    )
  }

  private async cleanupFailedSessionInitialization(
    sessionId: string,
    providerId?: string
  ): Promise<void> {
    try {
      const runtime = this.dependencies.runtime.resolveSession(toAppSessionId(sessionId))
      if (providerId === 'acp' && runtime.kind !== 'acp') {
        try {
          await this.dependencies.workdir.clearCompatibilityAcpSession(sessionId)
        } catch (error) {
          console.warn(
            `[SessionLifecycle] Failed to clear ACP session after initialization error ${sessionId}:`,
            error
          )
        }
      }

      await runtime.close()
    } catch (cleanupError) {
      console.warn(
        `[SessionLifecycle] Failed to cleanup session runtime after initialization error ${sessionId}:`,
        cleanupError
      )
    } finally {
      this.dependencies.sessions.delete(sessionId)
    }
  }

  private async hasInitialTurnInput(sessionId: string): Promise<boolean> {
    try {
      // An input may have reached Dim even if its user message has not projected yet.
      return (
        (await this.dependencies.transcript.hasMessages(sessionId)) ||
        this.dependencies.hasAdmittedOrUnresolvedInput(sessionId)
      )
    } catch (error) {
      console.warn(
        `[SessionLifecycle] Failed to inspect failed new session ${sessionId}; preserving it:`,
        error
      )
      return true
    }
  }

  private async cleanupFailedNewSession(sessionId: string, webContentsId: number): Promise<void> {
    try {
      if (this.dependencies.desktop.getActiveId(webContentsId) === sessionId) {
        this.dependencies.desktop.unbind(webContentsId)
      }
      const deletedSessionIds = await this.dependencies.deletion.deleteSessionTree(sessionId)
      if (deletedSessionIds.length > 0) {
        this.dependencies.projection.notify({ sessionIds: deletedSessionIds, reason: 'deleted' })
      }
    } catch (error) {
      console.warn(`[SessionLifecycle] Failed to cleanup failed new session ${sessionId}:`, error)
    }
  }

  private buildForkTitle(sourceTitle: string, customTitle?: string): string {
    const normalizedCustom = customTitle?.trim()
    if (normalizedCustom) return normalizedCustom
    const base = sourceTitle?.trim() || 'New Chat'
    return base.length >= 60 ? base.slice(0, 60).trim() : `${base} - Fork`
  }
}

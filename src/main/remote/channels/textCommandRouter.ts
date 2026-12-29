import {
  parsePermissionReply,
  parseQuestionBatchReply,
  questionBatchRetryHint
} from '../conversation/interaction'
import type { SessionWithState, ToolInteractionResponse } from '@shared/types/agent-interface'
import type {
  RemoteConversationExecution,
  RemoteConversationInput,
  RemoteConversationRunner,
  RemoteQueuedMessage
} from '../conversation/runner'
import { buildPendingInteractionText } from './pendingInteractionText'
import type {
  RemoteEndpointBindingMeta,
  RemotePendingInteraction,
  TelegramAgentOption,
  TelegramCommandPayload,
  TelegramModelProviderOption
} from '../types'

export interface TextCommandResult {
  replies: string[]
  conversation?: RemoteConversationExecution | RemoteQueuedMessage
}

const PENDING_ALLOWED_COMMANDS = new Set(['start', 'help', 'status', 'open', 'pending'])

export abstract class TextCommandRouter<Deps extends { runner: RemoteConversationRunner }> {
  constructor(protected readonly deps: Deps) {}

  protected async routeAuthorizedMessage<
    TResult extends TextCommandResult = TextCommandResult
  >(options: {
    command: string | undefined
    message: {
      command: TelegramCommandPayload | null
      text: string
      messageId: string
    }
    endpointKey: string
    bindingMeta: RemoteEndpointBindingMeta
    attachments?: RemoteConversationInput['attachments']
    beforePendingCheck?: () => TResult | null
    buildPendingPrompt?: (interaction: RemotePendingInteraction) => TResult
    buildStatusReply: () => Promise<string>
    beforeConversationSend?: () => TResult | null
  }): Promise<TResult> {
    try {
      const preCheck = options.beforePendingCheck?.()
      if (preCheck) {
        return preCheck
      }

      const pendingInteraction = await this.deps.runner.getPendingInteraction(options.endpointKey)
      if (pendingInteraction) {
        if (!options.command) {
          return (await this.handlePendingTextResponse(
            options.endpointKey,
            options.message.text,
            pendingInteraction
          )) as TResult
        }

        if (options.command === 'pending') {
          return (
            options.buildPendingPrompt?.(pendingInteraction) ??
            ({
              replies: [buildPendingInteractionText(pendingInteraction)]
            } as TResult)
          )
        }

        if (!PENDING_ALLOWED_COMMANDS.has(options.command)) {
          return {
            replies: [this.formatPendingCommandBlockedMessage(pendingInteraction)]
          } as TResult
        }
      }

      const sessionResult = this.handleSessionCommand(
        options.command,
        options.message,
        options.endpointKey,
        options.bindingMeta
      )
      if (sessionResult) {
        return (await sessionResult) as TResult
      }

      if (options.command === 'status') {
        return {
          replies: [await options.buildStatusReply()]
        } as TResult
      }

      const beforeSend = options.beforeConversationSend?.()
      if (beforeSend) {
        return beforeSend
      }

      const attachments = options.attachments ?? []
      const result: TextCommandResult = {
        replies: [],
        conversation:
          attachments.length > 0
            ? await this.deps.runner.sendInput(
                options.endpointKey,
                {
                  text: options.message.text,
                  attachments,
                  sourceMessageId: options.message.messageId
                },
                options.bindingMeta
              )
            : await this.deps.runner.sendText(
                options.endpointKey,
                options.message.text,
                options.bindingMeta
              )
      }
      return result as TResult
    } catch (error) {
      return {
        replies: [error instanceof Error ? error.message : String(error)]
      } as TResult
    }
  }

  protected async formatStatusReport(
    endpointKey: string,
    options: {
      title: string
      runtimeState: string
      lastError: string | null
      includeDefaultWorkdir?: boolean
      beforeDefaultAgentLines?: string[]
      afterWaitingLines: string[]
    }
  ): Promise<string> {
    const status = await this.deps.runner.getStatus(endpointKey)
    const defaultAgentId = await this.deps.runner.getDefaultAgentId()
    const defaultWorkdir =
      options.includeDefaultWorkdir === false
        ? null
        : await this.deps.runner.getDefaultWorkdir(endpointKey)

    return [
      options.title,
      `Runtime: ${options.runtimeState}`,
      ...(options.beforeDefaultAgentLines ?? []),
      `Default agent: ${defaultAgentId}`,
      ...(options.includeDefaultWorkdir === false
        ? []
        : [`Default workdir: ${defaultWorkdir?.trim() || 'none'}`]),
      `Current session: ${status.session ? this.formatSessionLabel(status.session) : 'none'}`,
      `Current agent: ${status.session?.agentId ?? 'none'}`,
      `Current model: ${status.session?.modelId ?? 'none'}`,
      `Current workdir: ${status.session?.projectDir?.trim() || 'none'}`,
      `Generating: ${status.isGenerating ? 'yes' : 'no'}`,
      `Waiting: ${status.pendingInteraction ? this.formatPendingStatus(status.pendingInteraction) : 'none'}`,
      ...options.afterWaitingLines,
      `Last error: ${options.lastError ?? 'none'}`
    ].join('\n')
  }

  protected formatStandardStartMessage(
    channelName: string,
    authorized: boolean,
    unauthorizedPrompt: string
  ): string {
    if (authorized) {
      return [
        `DeepChat ${channelName} Remote is ready.`,
        'Send any message to continue the bound session, or /help for commands.'
      ].join('\n')
    }

    return [`DeepChat ${channelName} Remote is online.`, unauthorizedPrompt].join('\n')
  }

  protected formatStandardHelpMessage(
    channelName: string,
    commands: ReadonlyArray<{ command: string; description: string }>
  ): string {
    return [
      `DeepChat ${channelName} Remote commands:`,
      ...commands.map((item) => `/${item.command} - ${item.description}`),
      'Plain text sends to the current bound session unless a tool interaction is waiting.'
    ].join('\n')
  }

  protected handleSessionCommand(
    command: string | undefined,
    message: { command: TelegramCommandPayload | null },
    endpointKey: string,
    bindingMeta: RemoteEndpointBindingMeta
  ): TextCommandResult | Promise<TextCommandResult> | undefined {
    switch (command) {
      case 'new':
        return this.createSession(endpointKey, message.command?.args?.trim(), bindingMeta)
      case 'sessions':
        return this.listSessions(endpointKey)
      case 'use': {
        const index = Number.parseInt(message.command?.args?.trim() ?? '', 10)
        if (!Number.isInteger(index) || index <= 0) {
          return { replies: ['Usage: /use <index>'] }
        }
        return this.useSession(endpointKey, index - 1, bindingMeta)
      }
      case 'stop':
        return this.stopSession(endpointKey)
      case 'open':
        return this.openSession(endpointKey)
      case 'pending':
        return { replies: ['No pending interaction is waiting.'] }
      case 'model':
        return this.handleModelCommand(message, endpointKey)
      case 'agent':
        return this.handleAgentCommand(message, endpointKey)
      default:
        return undefined
    }
  }

  private async createSession(
    endpointKey: string,
    title: string | undefined,
    bindingMeta: RemoteEndpointBindingMeta
  ): Promise<TextCommandResult> {
    const session = await this.deps.runner.createNewSession(endpointKey, title, bindingMeta)
    return { replies: [`Started a new session: ${this.formatSessionLabel(session)}`] }
  }

  private async listSessions(endpointKey: string): Promise<TextCommandResult> {
    const sessions = await this.deps.runner.listSessions(endpointKey)
    if (sessions.length === 0) {
      return { replies: ['No sessions were found.'] }
    }
    const lines = sessions.map((session, index) => this.formatSessionLine(session, index + 1))
    return { replies: [['Recent sessions:', ...lines].join('\n')] }
  }

  private async useSession(
    endpointKey: string,
    index: number,
    bindingMeta: RemoteEndpointBindingMeta
  ): Promise<TextCommandResult> {
    const session = await this.deps.runner.useSessionByIndex(endpointKey, index, bindingMeta)
    return { replies: [`Now using: ${this.formatSessionLabel(session)}`] }
  }

  private async stopSession(endpointKey: string): Promise<TextCommandResult> {
    const stopped = await this.deps.runner.stop(endpointKey)
    return {
      replies: [
        stopped ? 'Stopped the active generation.' : 'There is no active generation to stop.'
      ]
    }
  }

  private async openSession(endpointKey: string): Promise<TextCommandResult> {
    const result = await this.deps.runner.open(endpointKey)
    if (result.status === 'ok') {
      return { replies: [`Opened on desktop: ${this.formatSessionLabel(result.session)}`] }
    }
    return {
      replies: [
        result.status === 'windowNotFound'
          ? 'Could not find a DeepChat desktop window. Open DeepChat and try /open again.'
          : 'No bound session. Send a message, /new, or /use first.'
      ]
    }
  }

  protected async handleModelCommand(
    message: { command: TelegramCommandPayload | null },
    endpointKey: string
  ): Promise<TextCommandResult> {
    const session = await this.deps.runner.getCurrentSession(endpointKey)
    if (!session) {
      return {
        replies: ['No bound session. Send a message, /new, or /use first.']
      }
    }

    if (await this.deps.runner.isSessionModelLocked(session)) {
      return {
        replies: ['ACP sessions lock the model. Change the channel default agent instead.']
      }
    }

    const providers = await this.deps.runner.listAvailableModelProviders()
    if (providers.length === 0) {
      return {
        replies: ['No enabled providers or models are available.']
      }
    }

    const rawArgs = message.command?.args?.trim() ?? ''
    if (!rawArgs) {
      return {
        replies: [this.formatModelOverview(session, providers)]
      }
    }

    const [providerId, ...modelParts] = rawArgs.split(/\s+/)
    const modelId = modelParts.join(' ').trim()
    if (!providerId || !modelId) {
      return {
        replies: ['Usage: /model <providerId> <modelId>']
      }
    }

    const provider = providers.find((item) => item.providerId === providerId)
    const model = provider?.models.find((item) => item.modelId === modelId)
    if (!provider || !model) {
      return {
        replies: [
          `Model "${providerId} ${modelId}" is not enabled.\n\n${this.formatModelOverview(session, providers)}`
        ]
      }
    }

    const updatedSession = await this.deps.runner.setSessionModel(
      endpointKey,
      provider.providerId,
      model.modelId
    )

    return {
      replies: [
        [
          'Model updated.',
          `Session: ${this.formatSessionLabel(updatedSession)}`,
          `Provider: ${provider.providerName}`,
          `Model: ${model.modelName}`
        ].join('\n')
      ]
    }
  }

  protected async handleAgentCommand(
    message: { command: TelegramCommandPayload | null },
    endpointKey: string
  ): Promise<TextCommandResult> {
    const session = await this.deps.runner.getCurrentSession(endpointKey)
    if (!session) {
      return {
        replies: ['No bound session. Send a message, /new, or /use first.']
      }
    }

    const agents = await this.deps.runner.listAvailableAgents()
    if (agents.length === 0) {
      return {
        replies: ['No enabled agents are available.']
      }
    }

    const rawArgs = message.command?.args?.trim() ?? ''
    if (!rawArgs) {
      return {
        replies: [this.formatAgentOverview(session, agents)]
      }
    }

    const result = await this.deps.runner.setChannelDefaultAgent(endpointKey, rawArgs)
    return {
      replies: [
        [
          `Agent switched to ${result.agent.agentName} [${result.agent.agentId}] (${result.agent.agentType === 'acp' ? 'ACP' : 'DeepChat'}).`,
          `Started a new session: ${this.formatSessionLabel(result.session)}`,
          result.session.providerId
            ? `Provider / Model: ${result.session.providerId} / ${result.session.modelId || 'none'}`
            : 'Provider / Model: none'
        ].join('\n')
      ]
    }
  }

  protected async handlePendingTextResponse(
    endpointKey: string,
    text: string,
    interaction: RemotePendingInteraction
  ): Promise<TextCommandResult> {
    const response = this.resolvePendingTextResponse(text, interaction)
    if (!response) {
      return {
        replies: [this.formatPendingTextReplyHint(interaction, text)]
      }
    }

    const result = await this.deps.runner.respondToPendingInteraction(
      endpointKey,
      response,
      interaction
    )
    return {
      replies: [
        result.waitingForUserMessage
          ? 'Reply with your answer in your next message.'
          : this.describeInteractionResponse(interaction, response)
      ],
      ...(result.execution ? { conversation: result.execution } : {})
    }
  }

  private resolvePendingTextResponse(
    text: string,
    interaction: RemotePendingInteraction
  ): ToolInteractionResponse | null {
    const normalized = text.trim()
    if (!normalized) {
      return null
    }

    if (interaction.type === 'permission') {
      return parsePermissionReply(normalized, interaction)
    }

    const question = interaction.question
    if (!question) {
      return null
    }

    if (question.batch) {
      return parseQuestionBatchReply(normalized, question.batch)
    }

    if (!question.multiple) {
      if (/^\d+$/.test(normalized)) {
        const optionIndex = Number.parseInt(normalized, 10)
        if (optionIndex > 0 && optionIndex <= question.options.length) {
          return {
            kind: 'question_option',
            optionLabel: question.options[optionIndex - 1].label
          }
        }
      }

      const matchedOption = question.options.find(
        (option) =>
          option.label.localeCompare(normalized, undefined, { sensitivity: 'accent' }) === 0
      )
      if (matchedOption) {
        return {
          kind: 'question_option',
          optionLabel: matchedOption.label
        }
      }
    }

    if (question.multiple || question.custom !== false) {
      return {
        kind: 'question_custom',
        answerText: normalized
      }
    }

    return null
  }

  protected formatAgentOverview(session: SessionWithState, agents: TelegramAgentOption[]): string {
    return [
      `Session: ${this.formatSessionLabel(session)}`,
      `Current agent: ${session.agentId || 'none'}`,
      'Usage: /agent <id>',
      '',
      'Available agents:',
      ...agents.map(
        (agent) =>
          `- ${agent.agentName} [${agent.agentId}] (${agent.agentType === 'acp' ? 'ACP' : 'DeepChat'}${agent.source ? `, ${agent.source}` : ''})`
      )
    ].join('\n')
  }

  protected formatModelOverview(
    session: SessionWithState,
    providers: TelegramModelProviderOption[]
  ): string {
    return [
      `Session: ${this.formatSessionLabel(session)}`,
      `Current model: ${session.modelId ?? 'none'}`,
      'Usage: /model <providerId> <modelId>',
      '',
      'Available models:',
      ...providers.flatMap((provider) => [
        `${provider.providerName} (${provider.providerId})`,
        ...provider.models.map(
          (model) => `- ${model.modelName} (${provider.providerId} ${model.modelId})`
        )
      ])
    ].join('\n')
  }

  protected describeInteractionResponse(
    interaction: RemotePendingInteraction,
    response: ToolInteractionResponse
  ): string {
    if (interaction.type === 'permission' && response.kind === 'permission') {
      return response.granted ? 'Approved. Continuing...' : 'Denied.'
    }

    if (response.kind === 'question_option') {
      return `Selected: ${response.optionLabel}`
    }

    if (response.kind === 'question_custom') {
      return `Answer received: ${response.answerText.trim()}`
    }

    return 'Reply with your answer in a new message.'
  }

  protected formatPendingTextReplyHint(
    interaction: RemotePendingInteraction,
    text: string
  ): string {
    if (interaction.type === 'permission') {
      return 'Use /pending to review the current request and its reply code.'
    }

    if (interaction.question?.batch) {
      return questionBatchRetryHint(text, interaction.question.batch)
    }

    if (interaction.question?.multiple) {
      return 'Reply with your answer in plain text.'
    }

    if (interaction.question?.custom !== false) {
      return 'Reply with an option number, exact label, or your own answer.'
    }

    return 'Reply with an option number or exact label.'
  }

  protected formatPendingCommandBlockedMessage(interaction: RemotePendingInteraction): string {
    return `Resolve the pending ${interaction.type} first. Send /pending to review it again.`
  }

  protected formatPendingStatus(interaction: RemotePendingInteraction): string {
    const toolLabel = interaction.toolName.trim() || 'unknown tool'
    return `${interaction.type} via ${toolLabel}`
  }

  protected formatSessionLabel(session: Pick<SessionWithState, 'id' | 'title'>): string {
    return `${session.title} [${session.id}]`
  }

  protected formatSessionLine(session: SessionWithState, index: number): string {
    return `${index}. ${session.title} [${session.id}]`
  }
}

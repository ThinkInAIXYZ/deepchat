import {
  parsePermissionReply,
  parseQuestionBatchReply,
  permissionReplyCode,
  questionBatchRetryHint
} from './interaction'
import type { ToolInteractionResponse } from '@shared/types/agent-interface'
import type {
  RemotePendingInteraction,
  TelegramAgentMenuCallback,
  TelegramAgentOption,
  TelegramCallbackAnswer,
  TelegramInboundCallbackQuery,
  TelegramInboundEvent,
  TelegramInboundMessage,
  TelegramInlineKeyboardMarkup,
  TelegramModelProviderOption,
  TelegramOutboundAction,
  TelegramPendingInteractionCallback,
  TelegramPollerStatusSnapshot
} from '../types'
import {
  TELEGRAM_AGENT_MENU_TTL_MS,
  TELEGRAM_INTERACTION_CALLBACK_TTL_MS,
  TELEGRAM_MODEL_MENU_TTL_MS,
  TELEGRAM_REMOTE_COMMANDS,
  buildAgentMenuCancelCallbackData,
  buildAgentMenuChoiceCallbackData,
  buildModelMenuBackCallbackData,
  buildModelMenuCancelCallbackData,
  buildModelMenuChoiceCallbackData,
  buildModelMenuProviderCallbackData,
  parseAgentMenuCallbackData,
  parseModelMenuCallbackData,
  parsePendingInteractionCallbackData
} from '../types'
import {
  buildTelegramInteractionResolvedText,
  buildTelegramPendingInteractionPrompt
} from '../channels/telegram/telegramInteractionPrompt'
import type { RemoteConversationExecution, RemoteQueuedMessage } from './runner'
import { RemoteAuthGuard } from './authGuard'
import { RemoteBindingStore } from '../binding/store'
import { RemoteConversationRunner } from './runner'

export interface RemoteCommandRouteResult {
  replies: string[]
  outboundActions?: TelegramOutboundAction[]
  conversation?: RemoteConversationExecution | RemoteQueuedMessage
  callbackAnswer?: TelegramCallbackAnswer
  deferred?: Promise<RemoteCommandRouteContinuation>
}

export interface RemoteCommandRouteContinuation {
  replies?: string[]
  outboundActions?: TelegramOutboundAction[]
  conversation?: RemoteConversationExecution
}

type RemoteCommandRouterDeps = {
  authGuard: RemoteAuthGuard
  runner: RemoteConversationRunner
  bindingStore: RemoteBindingStore
  getPollerStatus: () => TelegramPollerStatusSnapshot
}

const TELEGRAM_PENDING_ALLOWED_COMMANDS = new Set(['start', 'help', 'status', 'open', 'pending'])

export class RemoteCommandRouter {
  constructor(private readonly deps: RemoteCommandRouterDeps) {}

  /** `isCurrent` turns false when the channel disconnects while the event is being handled. */
  async handleMessage(
    event: TelegramInboundEvent,
    isCurrent: () => boolean = () => true
  ): Promise<RemoteCommandRouteResult> {
    if (event.kind === 'callback_query') {
      return await this.handleCallbackQuery(event)
    }

    return await this.handleTextMessage(event, isCurrent)
  }

  async isTurnRunning(endpointKey: string): Promise<boolean> {
    return await this.deps.runner.isTurnRunning(endpointKey)
  }

  private async handleTextMessage(
    message: TelegramInboundMessage,
    isCurrent: () => boolean
  ): Promise<RemoteCommandRouteResult> {
    const endpointKey = this.deps.bindingStore.getEndpointKey(message)
    const command = message.command?.name

    if (command === 'start') {
      const auth = this.deps.authGuard.ensureAuthorized(message)
      return {
        replies: [this.formatStartMessage(auth.ok)]
      }
    }

    if (command === 'help') {
      return {
        replies: [this.formatHelpMessage()]
      }
    }

    if (command === 'pair') {
      return {
        replies: [this.deps.authGuard.pair(message, message.command?.args ?? '')]
      }
    }

    const auth = this.deps.authGuard.ensureAuthorized(message)
    if (!auth.ok) {
      return {
        replies: [auth.message]
      }
    }

    try {
      const pendingInteraction = await this.deps.runner.getPendingInteraction(endpointKey)
      if (pendingInteraction) {
        if (!command) {
          return await this.handlePendingTextResponse(endpointKey, message.text, pendingInteraction)
        }

        if (command === 'pending') {
          return this.buildPendingPromptResult(endpointKey, pendingInteraction)
        }

        if (!TELEGRAM_PENDING_ALLOWED_COMMANDS.has(command)) {
          return {
            replies: [this.formatPendingCommandBlockedMessage(pendingInteraction)]
          }
        }
      }

      switch (command) {
        case 'new': {
          const title = message.command?.args?.trim()
          const session = await this.deps.runner.createNewSession(endpointKey, title)
          return {
            replies: [`Started a new session: ${this.formatSessionLabel(session)}`]
          }
        }

        case 'sessions': {
          const sessions = await this.deps.runner.listSessions(endpointKey)
          if (sessions.length === 0) {
            return {
              replies: ['No sessions were found.']
            }
          }

          return {
            replies: [
              [
                'Recent sessions:',
                ...sessions.map((session, index) => this.formatSessionLine(session, index + 1))
              ].join('\n')
            ]
          }
        }

        case 'use': {
          const rawIndex = message.command?.args?.trim()
          const index = Number.parseInt(rawIndex ?? '', 10)
          if (!Number.isInteger(index) || index <= 0) {
            return {
              replies: ['Usage: /use <index>']
            }
          }

          const session = await this.deps.runner.useSessionByIndex(endpointKey, index - 1)
          return {
            replies: [`Now using: ${this.formatSessionLabel(session)}`]
          }
        }

        case 'stop': {
          const stopped = await this.deps.runner.stop(endpointKey, isCurrent)
          return {
            replies: [
              stopped ? 'Stopped the active generation.' : 'There is no active generation to stop.'
            ]
          }
        }

        case 'open': {
          const openResult = await this.deps.runner.open(endpointKey)
          return {
            replies: [
              openResult.status === 'ok'
                ? `Opened on desktop: ${this.formatSessionLabel(openResult.session)}`
                : openResult.status === 'windowNotFound'
                  ? 'Could not find a DeepChat desktop window. Open DeepChat and try /open again.'
                  : 'No bound session. Send a message, /new, or /use first.'
            ]
          }
        }

        case 'pending': {
          return {
            replies: ['No pending interaction is waiting.']
          }
        }

        case 'model': {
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

          const token = this.deps.bindingStore.createModelMenuState(
            endpointKey,
            session.id,
            providers
          )

          return {
            replies: [],
            outboundActions: [
              {
                type: 'sendMessage',
                text: this.formatProviderMenuText(session),
                replyMarkup: this.buildProviderMenuKeyboard(token, providers)
              }
            ]
          }
        }

        case 'agent': {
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

          const token = this.deps.bindingStore.createAgentMenuState(endpointKey, session.id, agents)

          return {
            replies: [],
            outboundActions: [
              {
                type: 'sendMessage',
                text: this.formatAgentMenuText(session, agents),
                replyMarkup: this.buildAgentMenuKeyboard(token, agents)
              }
            ]
          }
        }

        case 'status': {
          const runtime = this.deps.getPollerStatus()
          const status = await this.deps.runner.getStatus(endpointKey)
          const defaultAgentId = await this.deps.runner.getDefaultAgentId()
          const defaultWorkdir = await this.deps.runner.getDefaultWorkdir(endpointKey)
          const telegramConfig = this.deps.bindingStore.getTelegramConfig()
          return {
            replies: [
              [
                'DeepChat Telegram Remote',
                `Runtime: ${runtime.state}`,
                `Default agent: ${defaultAgentId}`,
                `Default workdir: ${defaultWorkdir ?? 'none'}`,
                `Current session: ${status.session ? this.formatSessionLabel(status.session) : 'none'}`,
                `Current agent: ${status.session?.agentId ?? 'none'}`,
                `Current model: ${status.session?.modelId ?? 'none'}`,
                `Current workdir: ${status.session?.projectDir?.trim() || 'none'}`,
                `Generating: ${status.isGenerating ? 'yes' : 'no'}`,
                `Waiting: ${status.pendingInteraction ? this.formatPendingStatus(status.pendingInteraction) : 'none'}`,
                `Allowed users: ${telegramConfig.allowlist.length}`,
                `Bindings: ${Object.keys(telegramConfig.bindings).length}`,
                `Last error: ${runtime.lastError ?? 'none'}`
              ].join('\n')
            ]
          }
        }

        default:
          break
      }

      const attachments = message.attachments ?? []
      return {
        replies: [],
        conversation:
          attachments.length > 0
            ? await this.deps.runner.sendInput(endpointKey, {
                text: message.text,
                attachments,
                sourceMessageId: String(message.messageId)
              })
            : await this.deps.runner.sendText(endpointKey, message.text)
      }
    } catch (error) {
      return {
        replies: [error instanceof Error ? error.message : String(error)]
      }
    }
  }

  private async handleCallbackQuery(
    event: TelegramInboundCallbackQuery
  ): Promise<RemoteCommandRouteResult> {
    const endpointKey = this.deps.bindingStore.getEndpointKey(event)
    const auth = this.deps.authGuard.ensureAuthorized(event)
    if (!auth.ok) {
      return {
        replies: [],
        callbackAnswer: {
          text: auth.message,
          showAlert: true
        }
      }
    }

    const pendingCallback = parsePendingInteractionCallbackData(event.data)
    if (pendingCallback) {
      return await this.handlePendingCallbackQuery(event, endpointKey, pendingCallback)
    }

    const pendingInteraction = await this.deps.runner.getPendingInteraction(endpointKey)
    if (pendingInteraction) {
      return {
        replies: [],
        callbackAnswer: {
          text: this.formatPendingCommandBlockedMessage(pendingInteraction),
          showAlert: true
        }
      }
    }

    const agentCallback = parseAgentMenuCallbackData(event.data)
    if (agentCallback) {
      return await this.handleAgentMenuCallback(event, endpointKey, agentCallback)
    }

    const callback = parseModelMenuCallbackData(event.data)
    if (!callback) {
      return {
        replies: [],
        callbackAnswer: {
          text: 'Unsupported Telegram remote action.',
          showAlert: false
        }
      }
    }

    const state = this.deps.bindingStore.getModelMenuState(
      callback.token,
      TELEGRAM_MODEL_MENU_TTL_MS
    )
    const expiredResult = this.buildExpiredMenuResult(event.messageId)
    if (!state || state.endpointKey !== endpointKey) {
      return expiredResult
    }

    const session = await this.deps.runner.getCurrentSession(endpointKey)
    if (!session || session.id !== state.sessionId) {
      this.deps.bindingStore.clearModelMenuState(callback.token)
      return expiredResult
    }

    try {
      switch (callback.action) {
        case 'provider': {
          const provider = state.providers[callback.providerIndex]
          if (!provider) {
            return expiredResult
          }

          return {
            replies: [],
            outboundActions: [
              {
                type: 'editMessageText',
                messageId: event.messageId,
                text: this.formatModelMenuText(session, provider),
                replyMarkup: this.buildModelMenuKeyboard(
                  callback.token,
                  callback.providerIndex,
                  provider
                )
              }
            ]
          }
        }

        case 'model': {
          const provider = state.providers[callback.providerIndex]
          const model = provider?.models[callback.modelIndex]
          if (!provider || !model) {
            return expiredResult
          }

          const updatedSession = await this.deps.runner.setSessionModel(
            endpointKey,
            provider.providerId,
            model.modelId
          )
          this.deps.bindingStore.clearModelMenuState(callback.token)

          return {
            replies: [],
            outboundActions: [
              {
                type: 'editMessageText',
                messageId: event.messageId,
                text: [
                  'Model updated.',
                  `Session: ${this.formatSessionLabel(updatedSession)}`,
                  `Provider: ${provider.providerName}`,
                  `Model: ${model.modelName}`
                ].join('\n'),
                replyMarkup: null
              }
            ],
            callbackAnswer: {
              text: 'Model switched.'
            }
          }
        }

        case 'back':
          return {
            replies: [],
            outboundActions: [
              {
                type: 'editMessageText',
                messageId: event.messageId,
                text: this.formatProviderMenuText(session),
                replyMarkup: this.buildProviderMenuKeyboard(callback.token, state.providers)
              }
            ]
          }

        case 'cancel':
          this.deps.bindingStore.clearModelMenuState(callback.token)
          return {
            replies: [],
            outboundActions: [
              {
                type: 'editMessageText',
                messageId: event.messageId,
                text: 'Model selection cancelled.',
                replyMarkup: null
              }
            ],
            callbackAnswer: {
              text: 'Cancelled.'
            }
          }
      }
    } catch (error) {
      return {
        replies: [],
        callbackAnswer: {
          text: error instanceof Error ? error.message : String(error),
          showAlert: true
        }
      }
    }
  }

  private async handlePendingCallbackQuery(
    event: TelegramInboundCallbackQuery,
    endpointKey: string,
    callback: TelegramPendingInteractionCallback
  ): Promise<RemoteCommandRouteResult> {
    const interaction = await this.deps.runner.getPendingInteraction(endpointKey)
    const state = this.deps.bindingStore.getPendingInteractionState(
      callback.token,
      TELEGRAM_INTERACTION_CALLBACK_TTL_MS
    )

    if (
      !interaction ||
      !state ||
      state.endpointKey !== endpointKey ||
      state.messageId !== interaction.messageId ||
      state.toolCallId !== interaction.toolCallId ||
      state.permissionCode !==
        (interaction.type === 'permission' ? permissionReplyCode(interaction) : undefined)
    ) {
      return await this.buildExpiredPendingInteractionResult(event.messageId, endpointKey)
    }

    const response = this.resolvePendingCallbackResponse(interaction, callback)
    if (!response) {
      return await this.buildExpiredPendingInteractionResult(event.messageId, endpointKey)
    }

    this.deps.bindingStore.clearPendingInteractionState(callback.token)

    return {
      replies: [],
      callbackAnswer: { text: 'Processing response...' },
      deferred: this.buildPendingCallbackContinuation(
        endpointKey,
        event.messageId,
        interaction,
        response
      )
    }
  }

  private async handlePendingTextResponse(
    endpointKey: string,
    text: string,
    interaction: RemotePendingInteraction
  ): Promise<RemoteCommandRouteResult> {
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

  private buildExpiredMenuResult(messageId: number): RemoteCommandRouteResult {
    return {
      replies: [],
      outboundActions: [
        {
          type: 'editMessageText',
          messageId,
          text: 'Model menu expired. Run /model again.',
          replyMarkup: null
        }
      ],
      callbackAnswer: {
        text: 'Model menu expired. Run /model again.',
        showAlert: true
      }
    }
  }

  private buildExpiredAgentMenuResult(messageId: number): RemoteCommandRouteResult {
    return {
      replies: [],
      outboundActions: [
        {
          type: 'editMessageText',
          messageId,
          text: 'Agent menu expired. Run /agent again.',
          replyMarkup: null
        }
      ],
      callbackAnswer: {
        text: 'Agent menu expired. Run /agent again.',
        showAlert: true
      }
    }
  }

  private async handleAgentMenuCallback(
    event: TelegramInboundCallbackQuery,
    endpointKey: string,
    callback: TelegramAgentMenuCallback
  ): Promise<RemoteCommandRouteResult> {
    const state = this.deps.bindingStore.getAgentMenuState(
      callback.token,
      TELEGRAM_AGENT_MENU_TTL_MS
    )
    const expiredResult = this.buildExpiredAgentMenuResult(event.messageId)
    if (!state || state.endpointKey !== endpointKey) {
      return expiredResult
    }

    const session = await this.deps.runner.getCurrentSession(endpointKey)
    if (!session || session.id !== state.sessionId) {
      this.deps.bindingStore.clearAgentMenuState(callback.token)
      return expiredResult
    }

    if (callback.action === 'cancel') {
      this.deps.bindingStore.clearAgentMenuState(callback.token)
      return {
        replies: [],
        outboundActions: [
          {
            type: 'editMessageText',
            messageId: event.messageId,
            text: 'Agent selection cancelled.',
            replyMarkup: null
          }
        ],
        callbackAnswer: {
          text: 'Cancelled.'
        }
      }
    }

    const agentOption = state.agents[callback.agentIndex]
    if (!agentOption) {
      return expiredResult
    }

    try {
      const result = await this.deps.runner.setChannelDefaultAgent(endpointKey, agentOption.agentId)
      this.deps.bindingStore.clearAgentMenuState(callback.token)

      return {
        replies: [],
        outboundActions: [
          {
            type: 'editMessageText',
            messageId: event.messageId,
            text: this.formatAgentSwitchSuccessText(result.agent, result.session),
            replyMarkup: null
          }
        ],
        callbackAnswer: {
          text: 'Agent switched.'
        }
      }
    } catch (error) {
      return {
        replies: [],
        callbackAnswer: {
          text: error instanceof Error ? error.message : String(error),
          showAlert: true
        }
      }
    }
  }

  private async buildExpiredPendingInteractionResult(
    messageId: number,
    endpointKey: string
  ): Promise<RemoteCommandRouteResult> {
    const interaction = await this.deps.runner.getPendingInteraction(endpointKey)
    if (!interaction) {
      return {
        replies: [],
        outboundActions: [
          {
            type: 'editMessageText',
            messageId,
            text: 'Pending interaction expired. Run /pending if another action is waiting.',
            replyMarkup: null
          }
        ],
        callbackAnswer: {
          text: 'Pending interaction expired.',
          showAlert: true
        }
      }
    }

    const prompt = this.createPendingPromptAction(
      endpointKey,
      interaction,
      'editMessageText',
      messageId
    )
    return {
      replies: [],
      outboundActions: [prompt],
      callbackAnswer: {
        text: 'Prompt refreshed.'
      }
    }
  }

  private buildProviderMenuKeyboard(
    token: string,
    providers: TelegramModelProviderOption[]
  ): TelegramInlineKeyboardMarkup {
    return {
      inline_keyboard: [
        ...providers.map((provider, index) => [
          {
            text: provider.providerName,
            callback_data: buildModelMenuProviderCallbackData(token, index)
          }
        ]),
        [
          {
            text: 'Cancel',
            callback_data: buildModelMenuCancelCallbackData(token)
          }
        ]
      ]
    }
  }

  private buildModelMenuKeyboard(
    token: string,
    providerIndex: number,
    provider: TelegramModelProviderOption
  ): TelegramInlineKeyboardMarkup {
    return {
      inline_keyboard: [
        ...provider.models.map((model, modelIndex) => [
          {
            text: model.modelName,
            callback_data: buildModelMenuChoiceCallbackData(token, providerIndex, modelIndex)
          }
        ]),
        [
          {
            text: 'Back',
            callback_data: buildModelMenuBackCallbackData(token)
          },
          {
            text: 'Cancel',
            callback_data: buildModelMenuCancelCallbackData(token)
          }
        ]
      ]
    }
  }

  private buildAgentMenuKeyboard(
    token: string,
    agents: TelegramAgentOption[]
  ): TelegramInlineKeyboardMarkup {
    return {
      inline_keyboard: [
        ...agents.map((agent, index) => [
          {
            text: this.formatAgentButtonLabel(agent),
            callback_data: buildAgentMenuChoiceCallbackData(token, index)
          }
        ]),
        [
          {
            text: 'Cancel',
            callback_data: buildAgentMenuCancelCallbackData(token)
          }
        ]
      ]
    }
  }

  private buildPendingPromptResult(
    endpointKey: string,
    interaction: RemotePendingInteraction
  ): RemoteCommandRouteResult {
    return {
      replies: [],
      outboundActions: [this.createPendingPromptAction(endpointKey, interaction, 'sendMessage')]
    }
  }

  private createPendingPromptAction(
    endpointKey: string,
    interaction: RemotePendingInteraction,
    mode: 'sendMessage' | 'editMessageText',
    messageId?: number
  ): TelegramOutboundAction {
    const token = this.deps.bindingStore.createPendingInteractionState(endpointKey, interaction)
    const prompt = buildTelegramPendingInteractionPrompt(interaction, token)
    if (mode === 'editMessageText' && typeof messageId === 'number') {
      return {
        type: 'editMessageText',
        messageId,
        text: prompt.text,
        replyMarkup: prompt.replyMarkup ?? null
      }
    }

    return {
      type: 'sendMessage',
      text: prompt.text,
      ...(prompt.replyMarkup ? { replyMarkup: prompt.replyMarkup } : {})
    }
  }

  private async buildPendingCallbackContinuation(
    endpointKey: string,
    messageId: number,
    interaction: RemotePendingInteraction,
    response: ToolInteractionResponse
  ): Promise<RemoteCommandRouteContinuation> {
    let result
    try {
      result = await this.deps.runner.respondToPendingInteraction(
        endpointKey,
        response,
        interaction
      )
    } catch {
      return {
        outboundActions: [
          {
            type: 'editMessageText',
            messageId,
            text: 'Response not applied. Use /pending to review the current request.',
            replyMarkup: null
          }
        ]
      }
    }

    return {
      outboundActions: [
        {
          type: 'editMessageText',
          messageId,
          text: buildTelegramInteractionResolvedText({
            interaction,
            responseText: this.describeInteractionResponse(interaction, response),
            waitingForUserMessage: result.waitingForUserMessage
          }),
          replyMarkup: null
        }
      ],
      ...(result.execution ? { conversation: result.execution } : {})
    }
  }

  private resolvePendingCallbackResponse(
    interaction: RemotePendingInteraction,
    callback: TelegramPendingInteractionCallback
  ): ToolInteractionResponse | null {
    if (interaction.type === 'permission') {
      if (callback.action === 'allow') {
        return { kind: 'permission', granted: true }
      }
      if (callback.action === 'deny') {
        return { kind: 'permission', granted: false }
      }
      return null
    }

    if (callback.action === 'other') {
      return { kind: 'question_other' }
    }

    if (callback.action !== 'option') {
      return null
    }

    const option = interaction.question?.options?.[callback.optionIndex]
    if (!option) {
      return null
    }

    return {
      kind: 'question_option',
      optionLabel: option.label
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
      const optionByIndex = Number.parseInt(normalized, 10)
      if (
        Number.isInteger(optionByIndex) &&
        optionByIndex > 0 &&
        optionByIndex <= question.options.length
      ) {
        return {
          kind: 'question_option',
          optionLabel: question.options[optionByIndex - 1].label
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

  private describeInteractionResponse(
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

  private formatPendingTextReplyHint(interaction: RemotePendingInteraction, text: string): string {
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

    return 'Reply with an option number or exact label, or use /pending to show the buttons again.'
  }

  private formatPendingCommandBlockedMessage(interaction: RemotePendingInteraction): string {
    return `Resolve the pending ${interaction.type} first. Use /pending to review it again.`
  }

  private formatPendingStatus(interaction: RemotePendingInteraction): string {
    const toolLabel = interaction.toolName.trim() || 'unknown tool'
    return `${interaction.type} via ${toolLabel}`
  }

  private formatStartMessage(isAuthorized: boolean): string {
    const statusLine = isAuthorized
      ? 'Status: paired'
      : 'Status: not paired. Use /pair <code> from DeepChat Remote settings.'

    return [
      'DeepChat Telegram remote control is ready.',
      statusLine,
      'Use /help to see the available commands.'
    ].join('\n')
  }

  private formatHelpMessage(): string {
    return [
      'Commands:',
      ...TELEGRAM_REMOTE_COMMANDS.map((item) =>
        item.command === 'pair'
          ? '/pair <code> - Authorize this Telegram account'
          : item.command === 'new'
            ? '/new [title] - Start a new DeepChat session'
            : item.command === 'use'
              ? '/use <index> - Bind a listed session'
              : `/${item.command} - ${item.description}`
      ),
      'Plain text sends to the current bound session unless a tool interaction is waiting.'
    ].join('\n')
  }

  private formatProviderMenuText(session: {
    title: string
    id: string
    providerId: string
    modelId: string
  }): string {
    return [
      `Session: ${this.formatSessionLabel(session)}`,
      `Current: ${session.providerId || 'none'} / ${session.modelId || 'none'}`,
      'Choose a provider:'
    ].join('\n')
  }

  private formatModelMenuText(
    session: { title: string; id: string; providerId: string; modelId: string },
    provider: TelegramModelProviderOption
  ): string {
    return [
      `Session: ${this.formatSessionLabel(session)}`,
      `Current: ${session.providerId || 'none'} / ${session.modelId || 'none'}`,
      `Provider: ${provider.providerName}`,
      'Choose a model:'
    ].join('\n')
  }

  private formatAgentMenuText(
    session: { title: string; id: string; agentId: string },
    agents: TelegramAgentOption[]
  ): string {
    const current = agents.find((agent) => agent.agentId === session.agentId)
    const currentLabel = current
      ? `${current.agentName} [${current.agentId}]`
      : session.agentId || 'none'
    return [
      `Session: ${this.formatSessionLabel(session)}`,
      `Current agent: ${currentLabel}`,
      'Choose an agent (switching starts a new session):'
    ].join('\n')
  }

  private formatAgentButtonLabel(agent: TelegramAgentOption): string {
    const typeLabel = agent.agentType === 'acp' ? 'ACP' : 'DeepChat'
    return `${agent.agentName} · ${typeLabel}`
  }

  private formatAgentSwitchSuccessText(
    agent: TelegramAgentOption,
    session: { title: string; id: string; providerId: string; modelId: string }
  ): string {
    const typeLabel = agent.agentType === 'acp' ? 'ACP' : 'DeepChat'
    const providerLine = session.providerId
      ? `Provider / Model: ${session.providerId} / ${session.modelId || 'none'}`
      : `Provider / Model: none`
    return [
      `Agent switched to ${agent.agentName} [${agent.agentId}] (${typeLabel}).`,
      `Started a new session: ${this.formatSessionLabel(session)}`,
      providerLine
    ].join('\n')
  }

  private formatSessionLine(
    session: { title: string; id: string; status: string },
    index: number
  ): string {
    return `${index}. ${session.title || 'Untitled'} (${session.status})`
  }

  private formatSessionLabel(session: { title: string; id: string }): string {
    const title = session.title?.trim() || 'Untitled'
    return `${title} [${session.id}]`
  }
}

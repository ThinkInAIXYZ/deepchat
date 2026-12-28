import { buildFeishuPendingInteractionText } from '../feishu/feishuInteractionPrompt'
import type { ToolInteractionResponse, SessionWithState } from '@shared/types/agent-interface'
import type {
  RemotePendingInteraction,
  TelegramAgentOption,
  TelegramModelProviderOption,
  WeixinIlinkInboundMessage,
  WeixinIlinkRuntimeStatusSnapshot
} from '../../types'
import {
  WEIXIN_ILINK_REMOTE_COMMANDS,
  buildWeixinIlinkBindingMeta,
  buildWeixinIlinkEndpointKey
} from '../../types'
import { TextCommandRouter, type TextCommandResult } from '../textCommandRouter'
import { RemoteBindingStore } from '../../binding/store'
import { RemoteConversationRunner } from '../../conversation/runner'
import { WeixinIlinkAuthGuard } from './authGuard'

export type WeixinIlinkCommandRouteResult = TextCommandResult

type WeixinIlinkCommandRouterDeps = {
  authGuard: WeixinIlinkAuthGuard
  runner: RemoteConversationRunner
  bindingStore: RemoteBindingStore
  getRuntimeStatus: () => WeixinIlinkRuntimeStatusSnapshot
}

const PENDING_ALLOWED_COMMANDS = new Set(['start', 'help', 'status', 'open', 'pending'])

export class WeixinIlinkCommandRouter extends TextCommandRouter<WeixinIlinkCommandRouterDeps> {
  async handleMessage(message: WeixinIlinkInboundMessage): Promise<WeixinIlinkCommandRouteResult> {
    const endpointKey = buildWeixinIlinkEndpointKey(message.accountId, message.userId)
    const bindingMeta = buildWeixinIlinkBindingMeta({
      userId: message.userId
    })
    const command = message.command?.name

    if (command === 'start') {
      const auth = this.deps.authGuard.ensureAuthorized(message)
      return {
        replies: [this.formatStartMessage(auth.ok, message.accountId)]
      }
    }

    if (command === 'help') {
      return {
        replies: [this.formatHelpMessage()]
      }
    }

    if (command === 'pair') {
      return {
        replies: ['Weixin iLink pairing is not available yet. Use QR login with the owner account.']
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
          return {
            replies: [this.formatPendingInteraction(pendingInteraction)]
          }
        }

        if (!PENDING_ALLOWED_COMMANDS.has(command)) {
          return {
            replies: [this.formatPendingCommandBlockedMessage(pendingInteraction)]
          }
        }
      }

      switch (command) {
        case 'new': {
          const title = message.command?.args?.trim()
          const session = await this.deps.runner.createNewSession(endpointKey, title, bindingMeta)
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

          const session = await this.deps.runner.useSessionByIndex(
            endpointKey,
            index - 1,
            bindingMeta
          )
          return {
            replies: [`Now using: ${this.formatSessionLabel(session)}`]
          }
        }
        case 'stop': {
          const stopped = await this.deps.runner.stop(endpointKey)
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
        case 'pending':
          return {
            replies: ['No pending interaction is waiting.']
          }
        case 'model':
          return await this.handleModelCommand(message, endpointKey)
        case 'agent':
          return await this.handleAgentCommand(message, endpointKey)
        case 'status': {
          const runtime = this.deps.getRuntimeStatus()
          const status = await this.deps.runner.getStatus(endpointKey)
          const defaultAgentId = await this.deps.runner.getDefaultAgentId()
          const account = this.deps.bindingStore.getWeixinIlinkAccount(message.accountId)
          return {
            replies: [
              [
                'DeepChat Weixin iLink Remote',
                `Runtime: ${runtime.state}`,
                `Account: ${message.accountId}`,
                `Owner: ${account?.ownerUserId ?? 'unknown'}`,
                `Default agent: ${defaultAgentId}`,
                `Current session: ${status.session ? this.formatSessionLabel(status.session) : 'none'}`,
                `Current agent: ${status.session?.agentId ?? 'none'}`,
                `Current model: ${status.session?.modelId ?? 'none'}`,
                `Current workdir: ${status.session?.projectDir?.trim() || 'none'}`,
                `Generating: ${status.isGenerating ? 'yes' : 'no'}`,
                `Waiting: ${status.pendingInteraction ? this.formatPendingStatus(status.pendingInteraction) : 'none'}`,
                `Bindings: ${Object.keys(account?.bindings ?? {}).length}`,
                `Last error: ${runtime.lastError ?? account?.lastFatalError ?? 'none'}`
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
            ? await this.deps.runner.sendInput(
                endpointKey,
                {
                  text: message.text,
                  attachments,
                  sourceMessageId: message.messageId
                },
                bindingMeta
              )
            : await this.deps.runner.sendText(endpointKey, message.text, bindingMeta)
      }
    } catch (error) {
      return {
        replies: [error instanceof Error ? error.message : String(error)]
      }
    }
  }

  protected override describeInteractionResponse(
    interaction: RemotePendingInteraction,
    response: ToolInteractionResponse
  ): string {
    if (interaction.type === 'permission') {
      return response.kind === 'permission' && response.granted
        ? 'Permission granted.'
        : 'Permission denied.'
    }

    return response.kind === 'question_option'
      ? `Selected option: ${response.optionLabel}`
      : 'Answer received.'
  }

  private formatPendingInteraction(interaction: RemotePendingInteraction): string {
    if (interaction.type === 'permission' || interaction.question?.batch) {
      return buildFeishuPendingInteractionText(interaction)
    }

    const question = interaction.question
    return [
      question?.question || 'Pending question',
      ...(question?.options.map((option, index) => `${index + 1}. ${option.label}`) ?? [])
    ].join('\n')
  }

  protected override formatPendingCommandBlockedMessage(
    interaction: RemotePendingInteraction
  ): string {
    return [
      'Finish the current pending interaction first.',
      this.formatPendingInteraction(interaction)
    ].join('\n\n')
  }

  protected override formatPendingTextReplyHint(
    interaction: RemotePendingInteraction,
    text: string
  ): string {
    return [
      'That reply could not be matched to the pending interaction.',
      ...(interaction.question?.batch ? [super.formatPendingTextReplyHint(interaction, text)] : []),
      this.formatPendingInteraction(interaction)
    ].join('\n\n')
  }

  protected override formatPendingStatus(interaction: RemotePendingInteraction): string {
    return interaction.type === 'permission'
      ? interaction.permission?.description || interaction.toolName
      : interaction.question?.question || interaction.toolName
  }

  private formatStartMessage(isAuthorized: boolean, accountId: string): string {
    return [
      'DeepChat Weixin iLink Remote',
      `Account: ${accountId}`,
      isAuthorized
        ? 'This owner account is authorized to control the current bot.'
        : 'This Weixin user is not authorized to control the current bot.',
      'Use /help to view available commands.'
    ].join('\n')
  }

  private formatHelpMessage(): string {
    return [
      'Available commands:',
      ...WEIXIN_ILINK_REMOTE_COMMANDS.map((item) => `/${item.command} - ${item.description}`)
    ].join('\n')
  }

  protected override formatSessionLabel(session: SessionWithState): string {
    return `${session.title || 'Untitled'} (${session.id})`
  }

  protected override formatSessionLine(session: SessionWithState, index: number): string {
    return `${index}. ${this.formatSessionLabel(session)}`
  }

  protected override formatModelOverview(
    session: SessionWithState,
    providers: TelegramModelProviderOption[]
  ): string {
    return [
      `Current model: ${session.providerId || 'none'} ${session.modelId || ''}`.trim(),
      'Available models:',
      ...providers.flatMap((provider) => [
        `${provider.providerId} (${provider.providerName})`,
        ...provider.models.map((model) => `  ${provider.providerId} ${model.modelId}`)
      ])
    ].join('\n')
  }

  protected override formatAgentOverview(
    session: SessionWithState,
    agents: TelegramAgentOption[]
  ): string {
    return [
      `Current agent: ${session.agentId || 'none'}`,
      'Usage: /agent <id>',
      'Available agents:',
      ...agents.map(
        (agent) =>
          `- ${agent.agentName} [${agent.agentId}] (${agent.agentType === 'acp' ? 'ACP' : 'DeepChat'}${agent.source ? `, ${agent.source}` : ''})`
      )
    ].join('\n')
  }
}

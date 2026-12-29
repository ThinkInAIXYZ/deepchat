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
import { buildPendingInteractionText } from '../pendingInteractionText'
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

    return await this.routeAuthorizedMessage({
      command,
      message,
      endpointKey,
      bindingMeta,
      attachments: message.attachments ?? [],
      buildPendingPrompt: (interaction) => ({
        replies: [this.formatPendingInteraction(interaction)]
      }),
      buildStatusReply: async () => {
        const runtime = this.deps.getRuntimeStatus()
        const account = this.deps.bindingStore.getWeixinIlinkAccount(message.accountId)
        return await this.formatStatusReport(endpointKey, {
          title: 'DeepChat Weixin iLink Remote',
          runtimeState: runtime.state,
          lastError: runtime.lastError ?? account?.lastFatalError ?? null,
          includeDefaultWorkdir: false,
          beforeDefaultAgentLines: [
            `Account: ${message.accountId}`,
            `Owner: ${account?.ownerUserId ?? 'unknown'}`
          ],
          afterWaitingLines: [`Bindings: ${Object.keys(account?.bindings ?? {}).length}`]
        })
      }
    })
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
      return buildPendingInteractionText(interaction)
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

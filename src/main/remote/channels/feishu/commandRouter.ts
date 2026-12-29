import type {
  FeishuInboundMessage,
  FeishuOutboundAction,
  FeishuRuntimeStatusSnapshot,
  RemotePendingInteraction
} from '../../types'
import { FEISHU_REMOTE_COMMANDS, buildFeishuBindingMeta, buildFeishuEndpointKey } from '../../types'
import { TextCommandRouter, type TextCommandResult } from '../textCommandRouter'
import { buildPendingInteractionText } from '../pendingInteractionText'
import { buildFeishuPendingInteractionCard } from './feishuInteractionPrompt'
import { FeishuAuthGuard } from './authGuard'
import { RemoteBindingStore } from '../../binding/store'
import { RemoteConversationRunner } from '../../conversation/runner'

export interface FeishuCommandRouteResult extends TextCommandResult {
  outboundActions?: FeishuOutboundAction[]
}

type FeishuCommandRouterDeps = {
  authGuard: FeishuAuthGuard
  runner: RemoteConversationRunner
  bindingStore: RemoteBindingStore
  getRuntimeStatus: () => FeishuRuntimeStatusSnapshot
}

export class FeishuCommandRouter extends TextCommandRouter<FeishuCommandRouterDeps> {
  async handleMessage(message: FeishuInboundMessage): Promise<FeishuCommandRouteResult> {
    const endpointKey = buildFeishuEndpointKey(message.chatId, message.threadId)
    const bindingMeta = buildFeishuBindingMeta({
      chatId: message.chatId,
      threadId: message.threadId,
      chatType: message.chatType
    })
    const command = message.command?.name

    if (command === 'start') {
      const auth = this.deps.authGuard.ensureAuthorized(message)
      if (!auth.ok && auth.silent) {
        return { replies: [] }
      }

      return {
        replies: [
          this.formatStandardStartMessage(
            'Feishu',
            auth.ok,
            'Pair first from a direct message with /pair <code> before using group control.'
          )
        ]
      }
    }

    if (command === 'help') {
      if (message.chatType !== 'p2p' && !message.mentionedBot) {
        return { replies: [] }
      }

      return {
        replies: [this.formatStandardHelpMessage('Feishu', FEISHU_REMOTE_COMMANDS)]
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
        replies: auth.silent ? [] : [auth.message]
      }
    }

    return await this.routeAuthorizedMessage<FeishuCommandRouteResult>({
      command,
      message,
      endpointKey,
      bindingMeta,
      attachments: (message.attachments ?? []).filter((attachment) => !attachment.failedDownload),
      beforePendingCheck: () =>
        message.allAttachmentsFailed
          ? { replies: ['Failed to load your attachment. Please resend.'] }
          : null,
      buildPendingPrompt: (interaction) => this.buildPendingPromptResult(interaction),
      buildStatusReply: async () => {
        const runtime = this.deps.getRuntimeStatus()
        const feishuConfig = this.deps.bindingStore.getFeishuConfig()
        return await this.formatStatusReport(endpointKey, {
          title: 'DeepChat Feishu Remote',
          runtimeState: runtime.state,
          lastError: runtime.lastError,
          afterWaitingLines: [
            `Paired users: ${feishuConfig.pairedUserOpenIds.length}`,
            `Bindings: ${Object.keys(feishuConfig.bindings).length}`
          ]
        })
      }
    })
  }

  private buildPendingPromptResult(
    interaction: RemotePendingInteraction
  ): FeishuCommandRouteResult {
    return {
      replies: [],
      outboundActions: [
        {
          type: 'sendCard',
          card: buildFeishuPendingInteractionCard(interaction),
          fallbackText: buildPendingInteractionText(interaction)
        }
      ]
    }
  }
}

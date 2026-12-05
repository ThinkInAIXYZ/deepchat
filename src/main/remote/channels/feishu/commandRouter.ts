import type {
  FeishuInboundMessage,
  FeishuOutboundAction,
  FeishuRuntimeStatusSnapshot,
  RemotePendingInteraction
} from '../../types'
import { FEISHU_REMOTE_COMMANDS, buildFeishuBindingMeta, buildFeishuEndpointKey } from '../../types'
import { TextCommandRouter, type TextCommandResult } from '../textCommandRouter'
import {
  buildFeishuPendingInteractionCard,
  buildFeishuPendingInteractionText
} from './feishuInteractionPrompt'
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

const FEISHU_PENDING_ALLOWED_COMMANDS = new Set(['start', 'help', 'status', 'open', 'pending'])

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
        return {
          replies: []
        }
      }

      return {
        replies: [this.formatStartMessage(auth.ok)]
      }
    }

    if (command === 'help') {
      if (message.chatType !== 'p2p' && !message.mentionedBot) {
        return {
          replies: []
        }
      }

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
        replies: auth.silent ? [] : [auth.message]
      }
    }

    try {
      if (message.allAttachmentsFailed) {
        return {
          replies: ['Failed to load your attachment. Please resend.']
        }
      }

      const pendingInteraction = await this.deps.runner.getPendingInteraction(endpointKey)
      if (pendingInteraction) {
        if (!command) {
          return await this.handlePendingTextResponse(endpointKey, message.text, pendingInteraction)
        }

        if (command === 'pending') {
          return this.buildPendingPromptResult(pendingInteraction)
        }

        if (!FEISHU_PENDING_ALLOWED_COMMANDS.has(command)) {
          return {
            replies: [this.formatPendingCommandBlockedMessage(pendingInteraction)]
          }
        }
      }

      const sessionResult = this.handleSessionCommand(command, message, endpointKey, bindingMeta)
      if (sessionResult) return await sessionResult

      if (command === 'status') {
        const runtime = this.deps.getRuntimeStatus()
        const status = await this.deps.runner.getStatus(endpointKey)
        const defaultAgentId = await this.deps.runner.getDefaultAgentId()
        const defaultWorkdir = await this.deps.runner.getDefaultWorkdir(endpointKey)
        const normalizedWorkdir = defaultWorkdir?.trim() || 'none'
        const feishuConfig = this.deps.bindingStore.getFeishuConfig()
        return {
          replies: [
            [
              'DeepChat Feishu Remote',
              `Runtime: ${runtime.state}`,
              `Default agent: ${defaultAgentId}`,
              `Default workdir: ${normalizedWorkdir}`,
              `Current session: ${status.session ? this.formatSessionLabel(status.session) : 'none'}`,
              `Current agent: ${status.session?.agentId ?? 'none'}`,
              `Current model: ${status.session?.modelId ?? 'none'}`,
              `Current workdir: ${status.session?.projectDir?.trim() || 'none'}`,
              `Generating: ${status.isGenerating ? 'yes' : 'no'}`,
              `Waiting: ${status.pendingInteraction ? this.formatPendingStatus(status.pendingInteraction) : 'none'}`,
              `Paired users: ${feishuConfig.pairedUserOpenIds.length}`,
              `Bindings: ${Object.keys(feishuConfig.bindings).length}`,
              `Last error: ${runtime.lastError ?? 'none'}`
            ].join('\n')
          ]
        }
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
                  attachments: attachments.filter((attachment) => !attachment.failedDownload),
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

  private buildPendingPromptResult(
    interaction: RemotePendingInteraction
  ): FeishuCommandRouteResult {
    return {
      replies: [],
      outboundActions: [
        {
          type: 'sendCard',
          card: buildFeishuPendingInteractionCard(interaction),
          fallbackText: buildFeishuPendingInteractionText(interaction)
        }
      ]
    }
  }

  private formatStartMessage(isAuthorized: boolean): string {
    if (isAuthorized) {
      return [
        'DeepChat Feishu Remote is ready.',
        'Send any message to continue the bound session, or /help for commands.'
      ].join('\n')
    }

    return [
      'DeepChat Feishu Remote is online.',
      'Pair first from a direct message with /pair <code> before using group control.'
    ].join('\n')
  }

  private formatHelpMessage(): string {
    return [
      'DeepChat Feishu Remote commands:',
      ...FEISHU_REMOTE_COMMANDS.map((item) => `/${item.command} - ${item.description}`),
      'Plain text sends to the current bound session unless a tool interaction is waiting.'
    ].join('\n')
  }
}

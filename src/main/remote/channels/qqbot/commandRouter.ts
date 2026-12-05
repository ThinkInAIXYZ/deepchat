import type { QQBotInboundMessage, QQBotRuntimeStatusSnapshot } from '../../types'
import { QQBOT_REMOTE_COMMANDS, buildQQBotBindingMeta, buildQQBotEndpointKey } from '../../types'
import { TextCommandRouter, type TextCommandResult } from '../textCommandRouter'
import { buildFeishuPendingInteractionText } from '../feishu/feishuInteractionPrompt'
import { QQBotAuthGuard, type QQBotAuthResult } from './authGuard'
import { RemoteBindingStore } from '../../binding/store'
import { RemoteConversationRunner } from '../../conversation/runner'

export type QQBotCommandRouteResult = TextCommandResult

type QQBotCommandRouterDeps = {
  authGuard: QQBotAuthGuard
  runner: RemoteConversationRunner
  bindingStore: RemoteBindingStore
  getRuntimeStatus: () => QQBotRuntimeStatusSnapshot
}

const QQBOT_PENDING_ALLOWED_COMMANDS = new Set(['start', 'help', 'status', 'open', 'pending'])

export class QQBotCommandRouter extends TextCommandRouter<QQBotCommandRouterDeps> {
  async handleMessage(message: QQBotInboundMessage): Promise<QQBotCommandRouteResult> {
    const endpointKey = buildQQBotEndpointKey(message.chatType, message.chatId)
    const bindingMeta = buildQQBotBindingMeta({
      chatId: message.chatId,
      chatType: message.chatType
    })
    const command = message.command?.name

    if (command === 'start') {
      const auth = this.deps.authGuard.ensureAuthorized(message)
      return {
        replies: [this.formatStartMessage(message.chatType, auth)]
      }
    }

    if (command === 'help') {
      if (message.chatType === 'group' && !message.mentionedBot) {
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
      const pendingInteraction = await this.deps.runner.getPendingInteraction(endpointKey)
      if (pendingInteraction) {
        if (!command) {
          return await this.handlePendingTextResponse(endpointKey, message.text, pendingInteraction)
        }

        if (command === 'pending') {
          return {
            replies: [buildFeishuPendingInteractionText(pendingInteraction)]
          }
        }

        if (!QQBOT_PENDING_ALLOWED_COMMANDS.has(command)) {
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
        const qqbotConfig = this.deps.bindingStore.getQQBotConfig()
        return {
          replies: [
            [
              'DeepChat QQBot Remote',
              `Runtime: ${runtime.state}`,
              `Default agent: ${defaultAgentId}`,
              `Default workdir: ${normalizedWorkdir}`,
              `Current session: ${status.session ? this.formatSessionLabel(status.session) : 'none'}`,
              `Current agent: ${status.session?.agentId ?? 'none'}`,
              `Current model: ${status.session?.modelId ?? 'none'}`,
              `Current workdir: ${status.session?.projectDir?.trim() || 'none'}`,
              `Generating: ${status.isGenerating ? 'yes' : 'no'}`,
              `Waiting: ${status.pendingInteraction ? this.formatPendingStatus(status.pendingInteraction) : 'none'}`,
              `Paired users: ${qqbotConfig.pairedUserIds.length}`,
              `Authorized groups: ${qqbotConfig.pairedGroupIds.length}`,
              `Bindings: ${Object.keys(qqbotConfig.bindings).length}`,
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

  private formatStartMessage(
    chatType: QQBotInboundMessage['chatType'],
    auth: QQBotAuthResult
  ): string {
    if (auth.ok) {
      return [
        'DeepChat QQBot Remote is ready.',
        'Send any message to continue the bound session, or /help for commands.'
      ].join('\n')
    }

    if (chatType === 'group') {
      return [
        'DeepChat QQBot Remote is online.',
        'Authorize this group with /pair <code> before using group control.'
      ].join('\n')
    }

    return [
      'DeepChat QQBot Remote is online.',
      'Pair first from a direct message with /pair <code> before using remote control.'
    ].join('\n')
  }

  private formatHelpMessage(): string {
    return [
      'DeepChat QQBot Remote commands:',
      ...QQBOT_REMOTE_COMMANDS.map((item) => `/${item.command} - ${item.description}`),
      'Plain text sends to the current bound session unless a tool interaction is waiting.'
    ].join('\n')
  }
}

import type { QQBotInboundMessage, QQBotRuntimeStatusSnapshot } from '../../types'
import { QQBOT_REMOTE_COMMANDS, buildQQBotBindingMeta, buildQQBotEndpointKey } from '../../types'
import { TextCommandRouter, type TextCommandResult } from '../textCommandRouter'
import { QQBotAuthGuard } from './authGuard'
import { RemoteBindingStore } from '../../binding/store'
import { RemoteConversationRunner } from '../../conversation/runner'

export type QQBotCommandRouteResult = TextCommandResult

type QQBotCommandRouterDeps = {
  authGuard: QQBotAuthGuard
  runner: RemoteConversationRunner
  bindingStore: RemoteBindingStore
  getRuntimeStatus: () => QQBotRuntimeStatusSnapshot
}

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
        replies: [
          this.formatStandardStartMessage(
            'QQBot',
            auth.ok,
            message.chatType === 'group'
              ? 'Authorize this group with /pair <code> before using group control.'
              : 'Pair first from a direct message with /pair <code> before using remote control.'
          )
        ]
      }
    }

    if (command === 'help') {
      if (message.chatType === 'group' && !message.mentionedBot) {
        return { replies: [] }
      }

      return {
        replies: [this.formatStandardHelpMessage('QQBot', QQBOT_REMOTE_COMMANDS)]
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

    return await this.routeAuthorizedMessage({
      command,
      message,
      endpointKey,
      bindingMeta,
      attachments: message.attachments ?? [],
      buildStatusReply: async () => {
        const runtime = this.deps.getRuntimeStatus()
        const qqbotConfig = this.deps.bindingStore.getQQBotConfig()
        return await this.formatStatusReport(endpointKey, {
          title: 'DeepChat QQBot Remote',
          runtimeState: runtime.state,
          lastError: runtime.lastError,
          afterWaitingLines: [
            `Paired users: ${qqbotConfig.pairedUserIds.length}`,
            `Authorized groups: ${qqbotConfig.pairedGroupIds.length}`,
            `Bindings: ${Object.keys(qqbotConfig.bindings).length}`
          ]
        })
      }
    })
  }
}

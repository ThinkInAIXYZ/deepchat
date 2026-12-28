import type { DiscordInboundMessage, DiscordRuntimeStatusSnapshot } from '../../types'
import {
  DISCORD_REMOTE_COMMANDS,
  buildDiscordBindingMeta,
  buildDiscordEndpointKey
} from '../../types'
import { TextCommandRouter, type TextCommandResult } from '../textCommandRouter'
import { DiscordAuthGuard } from './authGuard'
import { RemoteBindingStore } from '../../binding/store'
import { RemoteConversationRunner } from '../../conversation/runner'

export type DiscordCommandRouteResult = TextCommandResult

type DiscordCommandRouterDeps = {
  authGuard: DiscordAuthGuard
  runner: RemoteConversationRunner
  bindingStore: RemoteBindingStore
  getRuntimeStatus: () => DiscordRuntimeStatusSnapshot
}

export class DiscordCommandRouter extends TextCommandRouter<DiscordCommandRouterDeps> {
  async handleMessage(message: DiscordInboundMessage): Promise<DiscordCommandRouteResult> {
    const endpointKey = buildDiscordEndpointKey(message.chatType, message.chatId)
    const bindingMeta = buildDiscordBindingMeta({
      chatId: message.chatId,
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
            'Discord',
            auth.ok,
            message.chatType === 'channel'
              ? 'Authorize this channel with /pair <code> before using remote control here.'
              : 'Pair this DM with /pair <code> before using remote control.'
          )
        ]
      }
    }

    if (command === 'help') {
      if (message.chatType === 'channel' && message.kind === 'message' && !message.mentionedBot) {
        return { replies: [] }
      }

      return {
        replies: [this.formatStandardHelpMessage('Discord', DISCORD_REMOTE_COMMANDS)]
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
      attachments: message.attachments.map((attachment) => ({
        id: attachment.id,
        filename: attachment.filename,
        mediaType: attachment.contentType || 'application/octet-stream',
        size: attachment.size,
        url: attachment.url,
        resourceType: attachment.contentType?.startsWith('image/') ? 'image' : 'file'
      })),
      beforeConversationSend: () =>
        message.kind === 'interaction'
          ? {
              replies: [
                'Slash commands only support remote control commands. Send a regular message to chat with DeepChat.'
              ]
            }
          : null,
      buildStatusReply: async () => {
        const runtime = this.deps.getRuntimeStatus()
        const discordConfig = this.deps.bindingStore.getDiscordConfig()
        return await this.formatStatusReport(endpointKey, {
          title: 'DeepChat Discord Remote',
          runtimeState: runtime.state,
          lastError: runtime.lastError,
          afterWaitingLines: [
            `Paired channels: ${discordConfig.pairedChannelIds.length}`,
            `Bindings: ${Object.keys(discordConfig.bindings).length}`
          ]
        })
      }
    })
  }
}

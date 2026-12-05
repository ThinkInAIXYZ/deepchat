import type { DiscordInboundMessage, DiscordRuntimeStatusSnapshot } from '../../types'
import {
  DISCORD_REMOTE_COMMANDS,
  buildDiscordBindingMeta,
  buildDiscordEndpointKey
} from '../../types'
import { TextCommandRouter, type TextCommandResult } from '../textCommandRouter'
import { buildFeishuPendingInteractionText } from '../feishu/feishuInteractionPrompt'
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

const DISCORD_PENDING_ALLOWED_COMMANDS = new Set(['start', 'help', 'status', 'open', 'pending'])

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
        return {
          replies: []
        }
      }

      return {
        replies: [this.formatStartMessage(message.chatType, auth.ok)]
      }
    }

    if (command === 'help') {
      if (message.chatType === 'channel' && message.kind === 'message' && !message.mentionedBot) {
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

        if (!DISCORD_PENDING_ALLOWED_COMMANDS.has(command)) {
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
        const discordConfig = this.deps.bindingStore.getDiscordConfig()
        return {
          replies: [
            [
              'DeepChat Discord Remote',
              `Runtime: ${runtime.state}`,
              `Default agent: ${defaultAgentId}`,
              `Default workdir: ${normalizedWorkdir}`,
              `Current session: ${status.session ? this.formatSessionLabel(status.session) : 'none'}`,
              `Current agent: ${status.session?.agentId ?? 'none'}`,
              `Current model: ${status.session?.modelId ?? 'none'}`,
              `Current workdir: ${status.session?.projectDir?.trim() || 'none'}`,
              `Generating: ${status.isGenerating ? 'yes' : 'no'}`,
              `Waiting: ${status.pendingInteraction ? this.formatPendingStatus(status.pendingInteraction) : 'none'}`,
              `Paired channels: ${discordConfig.pairedChannelIds.length}`,
              `Bindings: ${Object.keys(discordConfig.bindings).length}`,
              `Last error: ${runtime.lastError ?? 'none'}`
            ].join('\n')
          ]
        }
      }

      if (message.kind === 'interaction') {
        return {
          replies: [
            'Slash commands only support remote control commands. Send a regular message to chat with DeepChat.'
          ]
        }
      }

      return {
        replies: [],
        conversation:
          message.attachments.length > 0
            ? await this.deps.runner.sendInput(
                endpointKey,
                {
                  text: message.text,
                  attachments: message.attachments.map((attachment) => ({
                    id: attachment.id,
                    filename: attachment.filename,
                    mediaType: attachment.contentType || 'application/octet-stream',
                    size: attachment.size,
                    url: attachment.url,
                    resourceType: attachment.contentType?.startsWith('image/') ? 'image' : 'file'
                  })),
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
    chatType: DiscordInboundMessage['chatType'],
    authorized: boolean
  ): string {
    if (authorized) {
      return [
        'DeepChat Discord Remote is ready.',
        'Send any message to continue the bound session, or /help for commands.'
      ].join('\n')
    }

    if (chatType === 'channel') {
      return [
        'DeepChat Discord Remote is online.',
        'Authorize this channel with /pair <code> before using remote control here.'
      ].join('\n')
    }

    return [
      'DeepChat Discord Remote is online.',
      'Pair this DM with /pair <code> before using remote control.'
    ].join('\n')
  }

  private formatHelpMessage(): string {
    return [
      'DeepChat Discord Remote commands:',
      ...DISCORD_REMOTE_COMMANDS.map((item) => `/${item.command} - ${item.description}`),
      'Plain text sends to the current bound session unless a tool interaction is waiting.'
    ].join('\n')
  }
}

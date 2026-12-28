import type { DiscordInboundMessage } from '../../types'
import { RemoteBindingStore } from '../../binding/store'
import { validatePairCode } from '../pairCode'

export type DiscordAuthResult =
  | {
      ok: true
      principalId: string
    }
  | {
      ok: false
      message: string
      silent?: boolean
    }

export class DiscordAuthGuard {
  constructor(private readonly bindingStore: RemoteBindingStore) {}

  ensureAuthorized(message: DiscordInboundMessage): DiscordAuthResult {
    if (message.chatType === 'channel' && message.kind === 'message' && !message.mentionedBot) {
      return {
        ok: false,
        message: '',
        silent: true
      }
    }

    if (this.bindingStore.isDiscordPairedChannel(message.chatId)) {
      return {
        ok: true,
        principalId: message.chatId
      }
    }

    return {
      ok: false,
      message:
        message.chatType === 'dm'
          ? 'This Discord DM is not paired. Generate a pair code in DeepChat Remote settings, then use /pair <code>.'
          : 'This Discord channel is not authorized. Generate a pair code in DeepChat Remote settings, then use /pair <code> in this channel.'
    }
  }

  pair(message: DiscordInboundMessage, rawCode: string): string {
    const error = validatePairCode(
      this.bindingStore,
      'discord',
      this.bindingStore.getDiscordPairingState(),
      rawCode
    )
    if (error) {
      return error
    }

    this.bindingStore.addDiscordPairedChannel(message.chatId)
    this.bindingStore.clearPairCode('discord')
    return `Pairing complete. Discord ${message.chatType === 'dm' ? 'DM' : 'channel'} ${message.chatId} is now authorized.`
  }
}

import type { QQBotInboundMessage } from '../../types'
import { RemoteBindingStore } from '../../binding/store'
import { validatePairCode } from '../pairCode'

export type QQBotAuthResult =
  | {
      ok: true
      principalId: string
    }
  | {
      ok: false
      message: string
      silent?: boolean
    }

export class QQBotAuthGuard {
  constructor(private readonly bindingStore: RemoteBindingStore) {}

  ensureAuthorized(message: QQBotInboundMessage): QQBotAuthResult {
    if (message.chatType === 'group' && !message.mentionedBot) {
      return {
        ok: false,
        message: '',
        silent: true
      }
    }

    if (message.chatType === 'c2c') {
      if (!message.senderUserId) {
        return {
          ok: false,
          message: 'Unable to verify your QQ account.'
        }
      }

      if (this.bindingStore.isQQBotPairedUser(message.senderUserId)) {
        return {
          ok: true,
          principalId: message.senderUserId
        }
      }

      return {
        ok: false,
        message:
          'This QQ account is not paired. Open Remote settings and use the current /pair code.'
      }
    }

    if (this.bindingStore.isQQBotPairedGroup(message.chatId)) {
      return {
        ok: true,
        principalId: message.chatId
      }
    }

    return {
      ok: false,
      message:
        'This QQ group is not authorized. Generate a /pair code in DeepChat Remote settings, then send /pair <code> in this group.'
    }
  }

  pair(message: QQBotInboundMessage, rawCode: string): string {
    const error = validatePairCode(
      this.bindingStore,
      'qqbot',
      this.bindingStore.getQQBotPairingState(),
      rawCode
    )
    if (error) {
      return error
    }

    if (message.chatType === 'c2c') {
      if (!message.senderUserId) {
        return 'Unable to verify your QQ account for pairing.'
      }

      this.bindingStore.addQQBotPairedUser(message.senderUserId)
      this.bindingStore.clearPairCode('qqbot')
      return `Pairing complete. QQ user ${message.senderUserId} is now authorized.`
    }

    this.bindingStore.addQQBotPairedGroup(message.chatId)
    this.bindingStore.clearPairCode('qqbot')
    return `Pairing complete. QQ group ${message.chatId} is now authorized.`
  }
}

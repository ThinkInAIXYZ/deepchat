import type { FeishuInboundMessage } from '../../types'
import { RemoteBindingStore } from '../../binding/store'
import { validatePairCode } from '../pairCode'

export type FeishuAuthResult =
  | {
      ok: true
      userOpenId: string
    }
  | {
      ok: false
      message: string
      silent?: boolean
    }

export class FeishuAuthGuard {
  constructor(private readonly bindingStore: RemoteBindingStore) {}

  ensureAuthorized(message: FeishuInboundMessage): FeishuAuthResult {
    if (message.chatType !== 'p2p' && !message.mentionedBot) {
      return {
        ok: false,
        message: '',
        silent: true
      }
    }

    if (!message.senderOpenId) {
      return {
        ok: false,
        message: 'Unable to verify your Feishu account.'
      }
    }

    if (this.bindingStore.isFeishuPairedUser(message.senderOpenId)) {
      return {
        ok: true,
        userOpenId: message.senderOpenId
      }
    }

    return {
      ok: false,
      message:
        'This Feishu account is not paired. Open Remote settings and use the current /pair code.'
    }
  }

  pair(message: FeishuInboundMessage, rawCode: string): string {
    if (message.chatType !== 'p2p') {
      return 'Pairing is only available in a private chat with the Feishu bot.'
    }

    if (!message.senderOpenId) {
      return 'Unable to verify your Feishu account for pairing.'
    }

    const error = validatePairCode(
      this.bindingStore,
      'feishu',
      this.bindingStore.getFeishuPairingState(),
      rawCode
    )
    if (error) {
      return error
    }

    this.bindingStore.addFeishuPairedUser(message.senderOpenId)
    this.bindingStore.clearPairCode('feishu')
    return `Pairing complete. Feishu user ${message.senderOpenId} is now authorized.`
  }
}

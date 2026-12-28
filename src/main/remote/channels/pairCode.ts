import { REMOTE_PAIR_CODE_MAX_FAILURES, type TelegramPairingState } from '../types'
import type { RemoteBindingStore } from '../binding/store'

export const validatePairCode = (
  bindingStore: RemoteBindingStore,
  channel: 'feishu' | 'qqbot' | 'discord',
  pairing: TelegramPairingState,
  rawCode: string
): string | null => {
  const normalizedCode = rawCode.trim()
  if (!/^\d{6}$/.test(normalizedCode)) {
    return 'Usage: /pair <6-digit-code>'
  }

  if (!pairing.code || !pairing.expiresAt || pairing.expiresAt <= Date.now()) {
    bindingStore.clearPairCode(channel)
    return 'Pairing code is missing or expired. Generate a new code from DeepChat Remote settings.'
  }

  if (pairing.code !== normalizedCode) {
    const result = bindingStore.recordPairCodeFailure(channel, REMOTE_PAIR_CODE_MAX_FAILURES)
    if (result.exhausted) {
      return 'Too many invalid pairing attempts. The current pairing code has expired. Generate a new code from DeepChat Remote settings.'
    }
    return 'Pairing code is invalid.'
  }

  return null
}

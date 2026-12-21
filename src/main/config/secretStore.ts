import type { SecretCryptoPort } from '@/host/ports'
import { getHostPorts } from '@/host/runtime'
import type { SettingsStore } from './settingsStore'

export class SecretStore {
  constructor(
    private readonly settings: SettingsStore,
    private readonly secrets: SecretCryptoPort = getHostPorts().secrets
  ) {}

  isAvailable(): boolean {
    try {
      return this.secrets.isEncryptionAvailable()
    } catch {
      return false
    }
  }

  get(key: string): string {
    const wrapped = this.settings.get<string>(key)
    if (!wrapped) {
      return ''
    }
    try {
      return this.secrets.decryptString(Buffer.from(wrapped, 'base64'))
    } catch (error) {
      console.error(`[SecretStore] Failed to decrypt ${key}:`, error)
      return ''
    }
  }

  getWrapped(key: string): string | undefined {
    return this.settings.get<string>(key)
  }

  wrap(value: string): string {
    if (!this.isAvailable()) {
      throw new Error('sync.error.safeStorageUnavailable')
    }
    return Buffer.from(this.secrets.encryptString(value)).toString('base64')
  }

  setWrapped(key: string, wrapped: string): void {
    this.settings.set(key, wrapped)
  }

  restoreWrapped(key: string, wrapped: string | undefined): void {
    if (wrapped === undefined) {
      this.settings.delete(key)
      return
    }
    this.settings.set(key, wrapped)
  }
}

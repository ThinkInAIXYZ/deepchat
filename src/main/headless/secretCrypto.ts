import { createCipheriv, createDecipheriv, randomBytes } from 'node:crypto'
import type { SecretCryptoPort, SecretStorageBackend } from '@/host/ports'

/**
 * Shared 4-byte envelope prefix for NSH-hosted AES-256-GCM secret blobs.
 * Layout: `dcn1` (4 bytes) || nonce (12 bytes) || ciphertext (N bytes) || gcmTag (16 bytes).
 * Matches `apps/desktop-nsh/ext/deepchat-native/src/secret_store.rs` byte-for-byte.
 */
export const HEADLESS_SECRET_ENVELOPE_MAGIC = Buffer.from('dcn1', 'ascii')
const NONCE_BYTES = 12
const TAG_BYTES = 16
const KEY_BYTES = 32

export function createAesGcmSecretCrypto(
  keyBase64: string,
  backend: SecretStorageBackend = 'nsh-keyring'
): SecretCryptoPort {
  const key = Buffer.from(keyBase64.trim(), 'base64')
  if (key.byteLength !== KEY_BYTES) {
    throw new Error(`Invalid headless secret master key length: expected ${KEY_BYTES} bytes`)
  }

  return {
    isEncryptionAvailable: () => true,
    getSelectedStorageBackend: () => backend,
    encryptString(plain: string): Buffer {
      const nonce = randomBytes(NONCE_BYTES)
      const cipher = createCipheriv('aes-256-gcm', key, nonce)
      const ciphertext = Buffer.concat([cipher.update(plain, 'utf8'), cipher.final()])
      const tag = cipher.getAuthTag()
      return Buffer.concat([HEADLESS_SECRET_ENVELOPE_MAGIC, nonce, ciphertext, tag])
    },
    decryptString(blob: Buffer): string {
      const minLen = HEADLESS_SECRET_ENVELOPE_MAGIC.byteLength + NONCE_BYTES + TAG_BYTES
      if (blob.byteLength < minLen) {
        throw new Error('Encrypted secret blob is truncated')
      }
      if (!blob.subarray(0, 4).equals(HEADLESS_SECRET_ENVELOPE_MAGIC)) {
        throw new Error('Unsupported secret blob magic prefix (expected dcn1)')
      }
      const nonce = blob.subarray(4, 4 + NONCE_BYTES)
      const tag = blob.subarray(blob.byteLength - TAG_BYTES)
      const ciphertext = blob.subarray(4 + NONCE_BYTES, blob.byteLength - TAG_BYTES)
      const decipher = createDecipheriv('aes-256-gcm', key, nonce)
      decipher.setAuthTag(tag)
      return Buffer.concat([decipher.update(ciphertext), decipher.final()]).toString('utf8')
    }
  }
}

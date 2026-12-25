export interface StorageProxyConfig {
  addr: string
  token: string
}

let capturedConfig: StorageProxyConfig | null = null

/**
 * Captures `DEEPCHAT_STORAGE_PROXY_ADDR` and `DEEPCHAT_STORAGE_PROXY_TOKEN` from `process.env`
 * and scrubs them immediately so no child process can inherit storage proxy credentials.
 */
export function captureAndScrubStorageProxyEnv(): StorageProxyConfig | null {
  if (capturedConfig) {
    return capturedConfig
  }
  const addr = process.env.DEEPCHAT_STORAGE_PROXY_ADDR?.trim()
  const token = process.env.DEEPCHAT_STORAGE_PROXY_TOKEN?.trim()
  delete process.env.DEEPCHAT_STORAGE_PROXY_ADDR
  delete process.env.DEEPCHAT_STORAGE_PROXY_TOKEN
  if (addr && token) {
    capturedConfig = { addr, token }
    return capturedConfig
  }
  return null
}

export function getStorageProxyConfig(): StorageProxyConfig | null {
  return capturedConfig ?? captureAndScrubStorageProxyEnv()
}

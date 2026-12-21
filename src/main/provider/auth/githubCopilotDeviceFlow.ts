import { getHostPorts } from '@/host/runtime'
import { exec } from 'child_process'
import logger from '@shared/logger'
import { z } from 'zod'
import { createProviderHttpErrorFromResponse, type ProviderHttpError } from '../providerFailure'
import { GITHUB_COPILOT_CHAT_HEADERS } from './githubCopilotProtocol'
export { GITHUB_COPILOT_CHAT_HEADERS } from './githubCopilotProtocol'

const GITHUB_DEVICE_URL = 'https://github.com/login/device'
const GITHUB_COPILOT_DEVICE_FLOW_CLIENT_ID = 'Iv1.b507a08c87ecfe98'
const GITHUB_TOKEN_PATTERN = /^[\x21-\x7e]+$/

export interface DeviceFlowConfig {
  clientId: string
  scope: string
}

export interface DeviceCodeResponse {
  device_code: string
  user_code: string
  verification_uri: string
  expires_in: number
  interval: number
}

export interface AccessTokenResponse {
  access_token?: string
  token_type?: string
  scope?: string
  error?: string
  error_description?: string
}

export interface CopilotTokenResponse {
  token: string
  expires_at: number
  refresh_in?: number
}

const CopilotTokenSchema = z.object({
  token: z.string().regex(GITHUB_TOKEN_PATTERN),
  expires_at: z.number().positive().finite(),
  refresh_in: z.number().nonnegative().finite().optional()
})

export async function createGitHubCopilotHttpError(
  response: Response,
  phase: 'token' | 'chat',
  secrets: string[]
): Promise<ProviderHttpError> {
  const body = await response.json().catch(() => null)
  const redact = (value: string): string => {
    let text = value
    for (const secret of secrets) {
      if (secret) text = text.replaceAll(secret, '[redacted]')
    }
    return text
      .replace(/(?:gh[opusr]_|github_pat_)[A-Za-z0-9_]+/g, '[redacted]')
      .replace(/Bearer\s+[^\s"',}]+/gi, 'Bearer [redacted]')
      .replace(/(?:access_token|refresh_token|api_key)["\s:=]+[^"'\s,}]+/gi, '[redacted]')
  }
  const sanitize = (value: unknown): string => {
    if (typeof value !== 'string') return ''
    let decoded = value
    for (let depth = 0; /%[a-f\d]{2}/i.test(decoded); depth++) {
      if (depth === 3) return '[redacted]'
      decoded = decoded.replace(/%([a-f\d]{2})/gi, (_, hex: string) =>
        String.fromCharCode(parseInt(hex, 16))
      )
      if (redact(decoded) !== decoded) return '[redacted]'
    }
    return redact(value)
      .replace(/[\r\n\0]/g, ' ')
      .slice(0, 500)
  }
  const serverMessage = sanitize(
    body?.error?.message ?? body?.error_details?.message ?? body?.message
  )
  const serverCode = sanitize(body?.error?.code ?? body?.error_details?.code ?? body?.code)
  const requestId = sanitize(
    response.headers.get('x-github-request-id') ?? response.headers.get('x-request-id')
  )
  const details = [
    serverMessage,
    /^[A-Za-z0-9._:-]{1,128}$/.test(serverCode) ? `code=${serverCode}` : '',
    /^[A-Za-z0-9._:-]{1,128}$/.test(requestId) ? `request_id=${requestId}` : ''
  ].filter(Boolean)
  const description = phase === 'token' ? 'token exchange failed' : 'API error'
  const headers = new Headers()
  for (const name of ['retry-after', 'retry-after-ms', 'x-should-retry']) {
    const value = response.headers.get(name)
    if (value && sanitize(value) === value) headers.set(name, value)
  }
  return createProviderHttpErrorFromResponse(
    `GitHub Copilot ${description}: ${response.status} ${sanitize(response.statusText)}` +
      (details.length ? ` - ${details.join('; ')}` : ''),
    { status: response.status, body: response.body, headers },
    `github_copilot_${phase}_http_error`
  )
}

export async function getGitHubCopilotToken(
  oauthToken: string,
  signal?: AbortSignal
): Promise<CopilotTokenResponse> {
  signal?.throwIfAborted()
  if (typeof oauthToken !== 'string' || !GITHUB_TOKEN_PATTERN.test(oauthToken)) {
    throw new Error('No GitHub OAuth token available. Please sign in to GitHub Copilot.')
  }
  try {
    const response = await fetch('https://api.github.com/copilot_internal/v2/token', {
      headers: {
        Authorization: `token ${oauthToken}`,
        Accept: 'application/json',
        'User-Agent': GITHUB_COPILOT_CHAT_HEADERS['User-Agent'],
        'X-GitHub-Api-Version': '2025-04-01'
      },
      ...(signal ? { signal } : {})
    })
    if (!response.ok) {
      throw await createGitHubCopilotHttpError(response, 'token', [oauthToken])
    }
    const result = CopilotTokenSchema.safeParse(await response.json().catch(() => null))
    if (!result.success) {
      throw new Error('Invalid GitHub Copilot token response')
    }
    return result.data
  } catch (error) {
    signal?.throwIfAborted()
    throw error
  }
}

export class GitHubCopilotDeviceFlow {
  private config: DeviceFlowConfig
  private pollingInterval: NodeJS.Timeout | null = null

  constructor(config: DeviceFlowConfig) {
    this.config = config
  }

  async startDeviceFlow(): Promise<string> {
    try {
      const deviceCodeResponse = await this.requestDeviceCode()

      await this.showUserCodeAndOpenBrowser(deviceCodeResponse)

      const accessToken = await this.pollForAccessToken(deviceCodeResponse)

      return accessToken
    } catch (error) {
      console.error('[GitHub Copilot] Device flow failed:', error)
      throw new Error(
        `Device flow authentication failed: ${error instanceof Error ? error.message : 'Unknown error'}`
      )
    }
  }

  private async requestDeviceCode(): Promise<DeviceCodeResponse> {
    const url = 'https://github.com/login/device/code'
    const body = {
      client_id: this.config.clientId,
      scope: this.config.scope
    }

    try {
      const response = await fetch(url, {
        method: 'POST',
        headers: {
          Accept: 'application/json',
          'Content-Type': 'application/json',
          'User-Agent': 'DeepChat/1.0.0'
        },
        body: JSON.stringify(body)
      })

      if (!response.ok) {
        const errorText = await response.text().catch(() => '')
        throw new Error(
          `Failed to request device code: ${response.status} ${response.statusText} - ${errorText}`
        )
      }

      const data = (await response.json()) as DeviceCodeResponse
      return data
    } catch (error) {
      console.warn(error)
      throw error
    }
  }

  private async showUserCodeAndOpenBrowser(deviceCodeResponse: DeviceCodeResponse): Promise<void> {
    const host = getHostPorts()
    const htmlContent = `
        <!DOCTYPE html>
        <html>
        <head>
          <meta charset="utf-8">
          <title>GitHub Copilot Device Authentication</title>
          <style>
            body {
              font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif;
              margin: 0;
              padding: 16px;
              background: #f6f8fa;
              display: flex;
              flex-direction: column;
              align-items: center;
              justify-content: center;
              min-height: 100vh;
              box-sizing: border-box;
            }
            .container {
              background: white;
              border-radius: 10px;
              padding: 16px 12px;
              box-shadow: 0 4px 12px rgba(0,0,0,0.10);
              text-align: center;
              max-width: 320px;
              width: 100%;
            }
            .user-code {
              font-size: 24px;
              font-weight: bold;
              color: #0969da;
              background: #f6f8fa;
              padding: 8px;
              border-radius: 6px;
              margin: 12px 0;
              letter-spacing: 2px;
              font-family: 'SF Mono', Monaco, 'Cascadia Code', monospace;
              word-break: break-all;
            }
          </style>
        </head>
        <body>
          <div class="container">
            <h1>GitHub Copilot Authentication</h1>
            <p>Visit ${GITHUB_DEVICE_URL} and enter this code:</p>
            <div class="user-code">${deviceCodeResponse.user_code}</div>
            <p>Expires in ${Math.floor(deviceCodeResponse.expires_in / 60)} minutes</p>
          </div>
        </body>
        </html>
      `

    try {
      host.clipboard.writeText(deviceCodeResponse.user_code)
    } catch {}

    return new Promise((resolve) => {
      const instructionWindow = host.authWindow?.openHtmlPopup({
        html: htmlContent,
        title: 'GitHub Copilot Device Authentication',
        width: 340,
        height: 320,
        onClosed: () => {
          resolve()
        }
      })

      setTimeout(async () => {
        try {
          const url = GITHUB_DEVICE_URL
          logger.info('Attempting to open URL:', url)
          if (process.platform === 'win32') {
            exec(`explorer "${url}"`, (error) => {
              if (error) {
                exec(`start "" "${url}"`, () => {})
              }
            })
          } else {
            await host.shell.openExternal(url)
          }
        } catch (error) {
          console.error('Failed to open browser:', error)
        }
      }, 300)

      setTimeout(
        () => {
          if (instructionWindow && !instructionWindow.isDestroyed()) {
            instructionWindow.close()
          }
          resolve()
        },
        instructionWindow ? 30000 : 500
      )
    })
  }

  private async pollForAccessToken(deviceCodeResponse: DeviceCodeResponse): Promise<string> {
    return new Promise((resolve, reject) => {
      const startTime = Date.now()
      const expiresAt = startTime + deviceCodeResponse.expires_in * 1000
      let pollCount = 0
      let currentInterval = deviceCodeResponse.interval

      const poll = async () => {
        pollCount++

        if (pollCount > 100) {
          if (this.pollingInterval) {
            clearInterval(this.pollingInterval)
            this.pollingInterval = null
          }
          reject(new Error('Maximum polling attempts exceeded'))
          return
        }

        if (Date.now() >= expiresAt) {
          if (this.pollingInterval) {
            clearInterval(this.pollingInterval)
            this.pollingInterval = null
          }
          reject(new Error('Device code expired'))
          return
        }

        try {
          const response = await fetch('https://github.com/login/oauth/access_token', {
            method: 'POST',
            headers: {
              Accept: 'application/json',
              'Content-Type': 'application/json',
              'User-Agent': 'DeepChat/1.0.0'
            },
            body: JSON.stringify({
              client_id: this.config.clientId,
              device_code: deviceCodeResponse.device_code,
              grant_type: 'urn:ietf:params:oauth:grant-type:device_code'
            })
          })

          if (!response.ok) {
            return
          }

          const data = (await response.json()) as AccessTokenResponse

          if (data.error) {
            switch (data.error) {
              case 'authorization_pending':
                return

              case 'slow_down':
                currentInterval += 5
                if (this.pollingInterval) {
                  clearInterval(this.pollingInterval)
                  this.pollingInterval = setInterval(poll, currentInterval * 1000)
                }
                return

              case 'expired_token':
                if (this.pollingInterval) {
                  clearInterval(this.pollingInterval)
                  this.pollingInterval = null
                }
                reject(new Error('Device code expired during polling'))
                return

              case 'access_denied':
                if (this.pollingInterval) {
                  clearInterval(this.pollingInterval)
                  this.pollingInterval = null
                }
                reject(new Error('User denied access to GitHub Copilot'))
                return

              default:
                if (this.pollingInterval) {
                  clearInterval(this.pollingInterval)
                  this.pollingInterval = null
                }
                reject(new Error(`OAuth error: ${data.error_description || data.error}`))
                return
            }
          }

          if (data.access_token) {
            if (this.pollingInterval) {
              clearInterval(this.pollingInterval)
              this.pollingInterval = null
            }
            resolve(data.access_token)
            return
          }
        } catch {
          return
        }
      }

      this.pollingInterval = setInterval(poll, deviceCodeResponse.interval * 1000)

      poll()
    })
  }

  public stopPolling(): void {
    if (this.pollingInterval) {
      clearInterval(this.pollingInterval)
      this.pollingInterval = null
    }
  }

  public dispose(): void {
    this.stopPolling()
  }
}

export function createGitHubCopilotDeviceFlow(clientIdOverride?: string): GitHubCopilotDeviceFlow {
  const clientId =
    clientIdOverride?.trim() ||
    import.meta.env.VITE_GITHUB_CLIENT_ID?.trim() ||
    GITHUB_COPILOT_DEVICE_FLOW_CLIENT_ID

  const config: DeviceFlowConfig = {
    clientId,
    scope: 'read:user read:org'
  }

  logger.info('[GitHub Copilot][DeviceFlow] Creating device flow with config:', {
    clientIdConfigured: !!clientId,
    scope: config.scope
  })

  return new GitHubCopilotDeviceFlow(config)
}

let globalDeviceFlowInstance: GitHubCopilotDeviceFlow | null = null
let globalDeviceFlowClientId: string | null = null

export function getGlobalGitHubCopilotDeviceFlow(
  clientIdOverride?: string
): GitHubCopilotDeviceFlow {
  const effectiveClientId =
    clientIdOverride?.trim() ||
    import.meta.env.VITE_GITHUB_CLIENT_ID?.trim() ||
    GITHUB_COPILOT_DEVICE_FLOW_CLIENT_ID

  if (!globalDeviceFlowInstance || globalDeviceFlowClientId !== effectiveClientId) {
    globalDeviceFlowInstance?.dispose()
    globalDeviceFlowInstance = null
    globalDeviceFlowInstance = createGitHubCopilotDeviceFlow(effectiveClientId)
    globalDeviceFlowClientId = effectiveClientId || null
  }
  return globalDeviceFlowInstance
}

export function disposeGlobalGitHubCopilotDeviceFlow(): void {
  if (globalDeviceFlowInstance) {
    globalDeviceFlowInstance.dispose()
    globalDeviceFlowInstance = null
  }
  globalDeviceFlowClientId = null
}

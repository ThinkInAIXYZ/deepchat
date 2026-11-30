import { BrowserWindow, clipboard, shell } from 'electron'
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

  /**
   * Start Device Flow authentication process
   */
  async startDeviceFlow(): Promise<string> {
    try {
      // Step 1: Request device code
      const deviceCodeResponse = await this.requestDeviceCode()

      // Step 2: Show user code and open browser
      await this.showUserCodeAndOpenBrowser(deviceCodeResponse)

      // Step 3: Poll for access token
      const accessToken = await this.pollForAccessToken(deviceCodeResponse)

      return accessToken
    } catch (error) {
      console.error('[GitHub Copilot] Device flow failed:', error)
      throw new Error(
        `Device flow authentication failed: ${error instanceof Error ? error.message : 'Unknown error'}`
      )
    }
  }

  /**
   * Step 1: Request device code
   */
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

  /**
   * Step 2: Show user code and open browser
   */
  private async showUserCodeAndOpenBrowser(deviceCodeResponse: DeviceCodeResponse): Promise<void> {
    return new Promise((resolve) => {
      // Create a window to display user code
      const instructionWindow = new BrowserWindow({
        width: 340,
        height: 320,
        show: false,
        webPreferences: {
          nodeIntegration: false,
          contextIsolation: true
        },
        autoHideMenuBar: true,
        title: 'GitHub Copilot Device Authentication',
        resizable: false,
        minimizable: false,
        maximizable: false
      })

      // 创建HTML内容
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
            .logo {
              width: 36px;
              height: 36px;
              margin: 0 auto 12px;
              background: #24292f;
              border-radius: 8px;
              display: flex;
              align-items: center;
              justify-content: center;
              color: white;
              font-size: 18px;
              font-weight: bold;
            }
            h1 {
              color: #24292f;
              margin: 0 0 8px;
              font-size: 18px;
              font-weight: 600;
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
            .instructions {
              color: #656d76;
              margin: 8px 0;
              line-height: 1.4;
              font-size: 14px;
            }
            .button {
              background: #0969da;
              color: white;
              border: none;
              padding: 8px 16px;
              border-radius: 5px;
              font-size: 13px;
              font-weight: 500;
              cursor: pointer;
              text-decoration: none;
              display: inline-block;
              margin: 8px 4px 4px;
              transition: background-color 0.2s;
            }
            .button.secondary {
              background: #f6f8fa;
              color: #24292f;
              border: 1px solid #d0d7de;
            }
            .footer {
              margin-top: 10px;
              font-size: 11px;
              color: #656d76;
            }
          </style>
        </head>
        <body>
          <div class="container">
            <div class="logo">🤖</div>
            <h1>GitHub Copilot Authentication</h1>
            <p class="instructions">
              Please visit the following address in your browser and enter the verification code:
              If the browser doesn't open automatically, please manually visit: https://github.com/login/device
            </p>
            <div class="user-code">${deviceCodeResponse.user_code}</div>
            <a href="#" class="button" onclick="openBrowser()">Open GitHub Authentication Page</a>
            <button class="button secondary" onclick="copyCode()">Copy Verification Code</button>
            <p class="footer">
              Verification code will expire in ${Math.floor(deviceCodeResponse.expires_in / 60)} minutes
            </p>
          </div>

          <script>
            async function openBrowser() {
              try {
                const githubUrl = GITHUB_DEVICE_URL;
                // Try to copy link to clipboard
                await window.electronAPI.copyToClipboard(githubUrl);

                // Try to open browser
                window.electronAPI.openExternal(githubUrl);

                // Show fallback message
                setTimeout(() => {
                  const msg = document.createElement('div');
                  msg.style.fontSize = '12px';
                  msg.style.color = '#0969da';
                  msg.style.marginTop = '8px';
                  msg.innerHTML = 'If the browser did not open automatically, the link has been copied to clipboard. Please paste it into your browser address bar.';
                  document.querySelector('.footer').appendChild(msg);
                }, 2000);
              } catch (error) {
                console.error('Failed to handle browser open:', error);
                alert('Please manually visit: ${GITHUB_DEVICE_URL}');
              }
            }

            function copyCode() {
              window.electronAPI.copyToClipboard('${deviceCodeResponse.user_code}');
              const button = event.target;
              const originalText = button.textContent;
              button.textContent = 'Copied!';
              button.style.background = '#28a745';
              setTimeout(() => {
                button.textContent = originalText;
                button.style.background = '';
              }, 2000);
            }
          </script>
        </body>
        </html>
      `

      // Load HTML content
      instructionWindow.loadURL(`data:text/html;charset=utf-8,${encodeURIComponent(htmlContent)}`)

      // Inject API
      instructionWindow.webContents.on('dom-ready', () => {
        instructionWindow.webContents.executeJavaScript(`
          window.electronAPI = {
            openExternal: (url) => {
              // Send message via console.log, main process receives via console-message event
              console.log(JSON.stringify({ type: 'open-external', url }));
            },
            copyToClipboard: (text) => {
              // Send message via console.log, main process receives via console-message event
              console.log(JSON.stringify({ type: 'copy-to-clipboard', text }));
            },
          };
        `)
      })

      // Handle messages
      instructionWindow.webContents.on('ipc-message', (_event, channel, ...args) => {
        if (channel === 'open-external') {
          shell.openExternal(args[0])
        }
      })

      // Listen to page messages
      instructionWindow.webContents.on('console-message', (_event, _level, message) => {
        try {
          const msg = typeof message === 'string' ? JSON.parse(message) : message
          if (msg.type === 'open-external') {
            shell.openExternal(msg.url)
          } else if (msg.type === 'copy-to-clipboard') {
            if (typeof msg.text === 'string') {
              clipboard.writeText(msg.text)
            }
          }
        } catch {
          // ignore
        }
      })

      instructionWindow.show()

      // Automatically open browser
      setTimeout(async () => {
        try {
          // Use fixed GitHub device activation page
          const url = GITHUB_DEVICE_URL
          logger.info('Attempting to open URL:', url)

          if (process.platform === 'win32') {
            // First try using explorer command
            exec(`explorer "${url}"`, (error) => {
              if (error) {
                console.error('Explorer command failed:', error)
                // If explorer fails, try using start command
                exec(`start "" "${url}"`, (startError) => {
                  if (startError) {
                    console.error('Start command failed:', startError)
                    // Use a safer method for clipboard operations
                    instructionWindow.webContents.executeJavaScript(`
                      const shouldCopy = confirm('Cannot automatically open browser. Copy link to clipboard?');
                      if (shouldCopy) {
                        // use the exposed Electron API for clipboard access
                        window.electronAPI.copyToClipboard('${url}');
                        alert('Link copied to clipboard. Please paste it into your browser address bar.');
                      } else {
                        alert('Please manually visit: ${url}');
                      }
                    `)
                  }
                })
              }
            })
          } else {
            // Non-Windows systems use default shell.openExternal
            await shell.openExternal(url)
          }
        } catch (error) {
          console.error('Failed to open browser:', error)
          instructionWindow.webContents.executeJavaScript(`
            alert('Cannot automatically open browser. Please manually visit: ${GITHUB_DEVICE_URL}');
          `)
        }
      }, 1000)

      // Set timeout to close window
      setTimeout(() => {
        if (!instructionWindow.isDestroyed()) {
          instructionWindow.close()
        }
        resolve()
      }, 30000) // Auto close after 30 seconds

      // Handle window close
      instructionWindow.on('closed', () => {
        resolve()
      })
    })
  }

  /**
   * Step 3: Poll for access token
   */
  private async pollForAccessToken(deviceCodeResponse: DeviceCodeResponse): Promise<string> {
    return new Promise((resolve, reject) => {
      const startTime = Date.now()
      const expiresAt = startTime + deviceCodeResponse.expires_in * 1000
      let pollCount = 0
      let currentInterval = deviceCodeResponse.interval

      const poll = async () => {
        pollCount++

        if (pollCount > 100) {
          // 增加最大轮询次数
          if (this.pollingInterval) {
            clearInterval(this.pollingInterval)
            this.pollingInterval = null
          }
          reject(new Error('Maximum polling attempts exceeded'))
          return
        }

        // Check if timed out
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
            return // Continue polling
          }

          const data = (await response.json()) as AccessTokenResponse

          if (data.error) {
            switch (data.error) {
              case 'authorization_pending':
                return // Continue polling

              case 'slow_down':
                // Increase polling interval by at least 5 seconds as per OAuth 2.0 spec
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
          // Continue polling, network errors may be temporary
          return
        }
      }

      // Start polling
      this.pollingInterval = setInterval(poll, deviceCodeResponse.interval * 1000)

      // Execute first poll immediately
      poll()
    })
  }

  /**
   * Stop polling
   */
  public stopPolling(): void {
    if (this.pollingInterval) {
      clearInterval(this.pollingInterval)
      this.pollingInterval = null
    }
  }

  /**
   * 清理资源
   */
  public dispose(): void {
    this.stopPolling()
  }
}

// GitHub Copilot Device Flow configuration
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

/**
 * 创建一个全局的 GitHub Copilot Device Flow 实例
 */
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

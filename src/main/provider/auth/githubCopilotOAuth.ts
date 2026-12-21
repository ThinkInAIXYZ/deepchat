import logger from '@shared/logger'
import { randomBytes } from 'crypto'
import type { AuthWindowHandle } from '@/host/ports'
import { getHostPorts } from '@/host/runtime'

export interface GitHubOAuthConfig {
  clientId: string
  clientSecret: string
  redirectUri: string
  scope: string
}

export class GitHubCopilotOAuth {
  private authWindow: AuthWindowHandle | null = null
  private state: string = ''

  constructor(private config: GitHubOAuthConfig) {}

  async startLogin(): Promise<string> {
    return new Promise((resolve, reject) => {
      this.state = randomBytes(16).toString('hex')

      const authUrl = this.buildAuthUrl()
      logger.info('Starting GitHub OAuth with URL:', authUrl)

      const authWindowPort = getHostPorts().authWindow
      if (!authWindowPort) {
        void getHostPorts().shell.openExternal(authUrl)
        reject(
          new Error(
            'Embedded OAuth window is unavailable in headless mode; use GitHub Copilot Device Flow instead.'
          )
        )
        return
      }

      this.authWindow = authWindowPort.openOAuthPopup({
        url: authUrl,
        width: 500,
        height: 700,
        title: 'GitHub Copilot Authorization',
        onNavigate: (url) => {
          logger.info('Navigated to:', url)
          this.handleCallback(url, resolve, reject)
        },
        onClosed: () => {
          this.authWindow = null
          reject(new Error('User cancelled authorization'))
        }
      })

      setTimeout(() => {
        if (this.authWindow) {
          this.closeWindow()
          reject(new Error('Authorization timeout'))
        }
      }, 300000)
    })
  }

  private buildAuthUrl(): string {
    const params = new URLSearchParams({
      client_id: this.config.clientId,
      redirect_uri: this.config.redirectUri,
      scope: this.config.scope,
      state: this.state,
      response_type: 'code'
    })

    return `https://github.com/login/oauth/authorize?${params.toString()}`
  }

  private handleCallback(
    url: string,
    resolve: (code: string) => void,
    reject: (error: Error) => void
  ): void {
    try {
      const urlObj = new URL(url)

      if (url.startsWith(this.config.redirectUri)) {
        const code = urlObj.searchParams.get('code')
        const error = urlObj.searchParams.get('error')
        const returnedState = urlObj.searchParams.get('state')

        if (returnedState !== this.state) {
          console.error('State mismatch:', returnedState, 'vs', this.state)
          this.closeWindow()
          reject(new Error('Security verification failed: state parameter mismatch'))
          return
        }

        if (error) {
          console.error('OAuth error:', error)
          this.closeWindow()
          reject(new Error(`GitHub authorization failed: ${error}`))
        } else if (code) {
          logger.info('OAuth success, received authorization code')
          this.closeWindow()
          resolve(code)
        } else {
          console.warn('No code or error in callback URL:', url)
        }
      }
    } catch (error) {
      console.error('Error parsing callback URL:', error)
      this.closeWindow()
      reject(new Error('Failed to parse callback URL'))
    }
  }

  async exchangeCodeForToken(code: string): Promise<string> {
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
          client_secret: this.config.clientSecret,
          code: code,
          redirect_uri: this.config.redirectUri
        })
      })

      if (!response.ok) {
        throw new Error(`Token exchange failed: ${response.status} ${response.statusText}`)
      }

      const data = (await response.json()) as {
        access_token?: string
        error?: string
        error_description?: string
      }

      if (data.error) {
        throw new Error(`Token exchange error: ${data.error_description || data.error}`)
      }

      if (!data.access_token) {
        throw new Error('No access token received')
      }

      return data.access_token
    } catch (error) {
      console.error('Token exchange failed:', error)
      throw error
    }
  }

  private closeWindow(): void {
    if (this.authWindow && !this.authWindow.isDestroyed()) {
      this.authWindow.close()
      this.authWindow = null
    }
  }
}

export function createGitHubCopilotOAuth(clientIdOverride?: string): GitHubCopilotOAuth {
  const clientId = clientIdOverride?.trim() || import.meta.env.VITE_GITHUB_CLIENT_ID
  const clientSecret = import.meta.env.VITE_GITHUB_CLIENT_SECRET
  const redirectUri =
    import.meta.env.VITE_GITHUB_REDIRECT_URI || 'https://deepchatai.cn/auth/github/callback'

  logger.info('GitHub OAuth Configuration:')
  logger.info('- Client ID configured:', clientId ? '✅' : '❌')
  logger.info('- Client ID override provided:', clientIdOverride ? '✅' : '❌')
  logger.info('- Client Secret configured:', clientSecret ? '✅' : '❌')
  logger.info('- Redirect URI:', redirectUri)
  logger.info('- Environment variables check:')
  logger.info(
    '  - import.meta.env.VITE_GITHUB_CLIENT_ID:',
    import.meta.env.VITE_GITHUB_CLIENT_ID ? 'EXISTS' : 'NOT SET'
  )
  logger.info(
    '  - import.meta.env.VITE_GITHUB_CLIENT_SECRET:',
    import.meta.env.VITE_GITHUB_CLIENT_SECRET ? 'EXISTS' : 'NOT SET'
  )
  logger.info(
    '  - import.meta.env.VITE_GITHUB_REDIRECT_URI:',
    import.meta.env.VITE_GITHUB_REDIRECT_URI ? 'EXISTS' : 'NOT SET'
  )

  if (!clientId) {
    throw new Error(
      'GitHub Client ID is required. Please enter it in the Copilot settings input or set GITHUB_CLIENT_ID / VITE_GITHUB_CLIENT_ID in .env.'
    )
  }

  if (!clientSecret) {
    throw new Error(
      'GITHUB_CLIENT_SECRET environment variable is required. Please create a .env file with your GitHub OAuth Client Secret. You can use either GITHUB_CLIENT_SECRET or VITE_GITHUB_CLIENT_SECRET.'
    )
  }

  const config: GitHubOAuthConfig = {
    clientId,
    clientSecret,
    redirectUri,
    scope: 'read:user read:org'
  }
  if (getHostPorts().paths.isDev()) {
    logger.info('Final OAuth config:', {
      clientIdConfigured: !!config.clientId,
      redirectUri: config.redirectUri,
      scope: config.scope,
      clientSecretConfigured: !!config.clientSecret
    })
  }

  return new GitHubCopilotOAuth(config)
}

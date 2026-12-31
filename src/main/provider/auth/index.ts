import type { ProviderSettingsPort } from '@/provider/settings'
import logger from '@shared/logger'
import { BrowserWindow, webContents, type WebContents } from 'electron'
import * as http from 'http'
import { URL } from 'url'
import { createGitHubCopilotOAuth } from './githubCopilotOAuth'
import { getGitHubCopilotToken, getGlobalGitHubCopilotDeviceFlow } from './githubCopilotDeviceFlow'
import {
  getGlobalChatGPTAuth,
  initializeGlobalChatGPTAuth,
  type ChatGPTAuthOptions
} from './chatgpt'
import { TOKENDANCE_BASE_URL } from '../defaults'
import { createTokenDanceKey } from './tokenDance'
import { TraceEngineAuth } from './traceEngine'
import { getGlobalXaiGrokAuth, initializeGlobalXaiGrokAuth } from './xaiGrok'
import type { ChatGPTAuthStatus, ChatGPTLogoutResult, ChatGPTNotice } from '@shared/types/chatgpt'
import type { XaiGrokAuthStatus } from '@shared/types/xai-grok'
import type { DeepchatEventPublisher } from '@shared/contracts/events'
import type { LLM_PROVIDER } from '@shared/types/provider'

import type { OAuthConfig, OAuthServicePort } from '@shared/types/oauth'

export class OAuthService implements OAuthServicePort {
  private authWindow: BrowserWindow | null = null
  private callbackServer: http.Server | null = null
  private callbackPort = 3000
  private tokenDanceAttempt?: { webContentsId: number; controller: AbortController }
  private readonly traceEngineAuth = new TraceEngineAuth()
  private releaseTraceEngineOwner: () => void = () => {}

  constructor(
    private readonly providerSettings: Pick<
      ProviderSettingsPort,
      'getProviderById' | 'setProviderById'
    >,
    publishEvent: DeepchatEventPublisher,
    chatgpt: Omit<ChatGPTAuthOptions, 'publishEvent'> = {}
  ) {
    initializeGlobalChatGPTAuth({ ...chatgpt, publishEvent })
    initializeGlobalXaiGrokAuth(publishEvent)
  }

  private saveGitHubCopilotCredential(provider: LLM_PROVIDER, apiKey: string): void {
    const current = this.providerSettings.getProviderById(provider.id)
    if (
      !current ||
      current.apiType !== provider.apiType ||
      current.apiKey !== provider.apiKey ||
      (current.copilotClientId?.trim() || '') !== (provider.copilotClientId?.trim() || '')
    ) {
      throw new Error('GitHub Copilot configuration changed during sign-in. Please try again.')
    }
    this.providerSettings.setProviderById(provider.id, { ...current, apiKey })
  }

  async startGitHubCopilotDeviceFlowLogin(providerId: string): Promise<boolean> {
    try {
      const provider = this.providerSettings.getProviderById(providerId)
      if (!provider) throw new Error(`Provider ${providerId} not found`)
      const githubDeviceFlow = getGlobalGitHubCopilotDeviceFlow(provider.copilotClientId)

      const accessToken = await githubDeviceFlow.startDeviceFlow()

      await getGitHubCopilotToken(accessToken)
      this.saveGitHubCopilotCredential(provider, accessToken)
      logger.info('[GitHub Copilot] Device Flow login completed successfully')

      return true
    } catch (error) {
      console.error('[GitHub Copilot] Device Flow login failed:', error)
      throw error
    }
  }

  async getChatGPTStatus(): Promise<ChatGPTAuthStatus> {
    return getGlobalChatGPTAuth().getStatus()
  }

  async startChatGPTLogin(options?: { requestPlanConsent?: boolean }): Promise<ChatGPTAuthStatus> {
    return getGlobalChatGPTAuth().startLogin(options)
  }

  async reopenChatGPTBrowser(): Promise<ChatGPTAuthStatus> {
    return getGlobalChatGPTAuth().reopenBrowser()
  }

  async cancelChatGPTLogin(): Promise<ChatGPTAuthStatus> {
    return getGlobalChatGPTAuth().cancelLogin()
  }

  async logoutChatGPT(): Promise<ChatGPTLogoutResult> {
    return getGlobalChatGPTAuth().logout()
  }

  async dismissChatGPTNotice(notice: ChatGPTNotice): Promise<ChatGPTAuthStatus> {
    return getGlobalChatGPTAuth().dismissNotice(notice)
  }

  async connectTokenDance(webContentsId: number): Promise<boolean> {
    const owner = webContents.fromId(webContentsId)
    if (!owner || owner.isDestroyed() || this.tokenDanceAttempt) return false
    const controller = new AbortController()
    const cancel = () => controller.abort()
    const onNavigation = (details: { isMainFrame: boolean; isSameDocument: boolean }) => {
      if (details.isMainFrame && !details.isSameDocument) cancel()
    }
    const getTarget = () => {
      const provider = this.providerSettings.getProviderById('tokendance')
      if (
        provider?.id !== 'tokendance' ||
        provider.apiKey?.trim() ||
        provider.apiType !== 'openai-completions' ||
        (provider.baseUrl?.trim() || TOKENDANCE_BASE_URL).replace(/\/+$/, '') !==
          TOKENDANCE_BASE_URL
      ) {
        throw new Error('TokenDance provider configuration changed')
      }
      return provider
    }
    this.tokenDanceAttempt = { webContentsId, controller }
    owner.once('destroyed', cancel)
    owner.on('did-start-navigation', onNavigation)
    try {
      getTarget()
      const apiKey = await createTokenDanceKey(controller.signal, getTarget)
      controller.signal.throwIfAborted()
      this.providerSettings.setProviderById('tokendance', { ...getTarget(), apiKey })
      return true
    } catch {
      // Callback parameters, exchange errors and credentials must stay out of IPC and logs.
      if (controller.signal.aborted) return false
      throw new Error('TokenDance authorization failed')
    } finally {
      owner.removeListener('destroyed', cancel)
      owner.removeListener('did-start-navigation', onNavigation)
      this.tokenDanceAttempt = undefined
    }
  }

  cancelTokenDanceConnect(webContentsId: number): void {
    if (this.tokenDanceAttempt?.webContentsId === webContentsId) {
      this.tokenDanceAttempt.controller.abort()
    }
  }

  async beginTraceEngineConnect(webContentsId: number): Promise<string> {
    const owner = webContents.fromId(webContentsId)
    if (!owner || owner.isDestroyed()) throw new Error('The window that asked has closed.')
    const release = this.cancelTraceEngineConnectWith(owner)
    try {
      return await this.traceEngineAuth.begin()
    } catch (error) {
      release()
      throw error
    }
  }

  async finishTraceEngineConnect(providerId: string): Promise<boolean> {
    // Kept from before the wait: a newer request may have replaced it by the end.
    const release = this.releaseTraceEngineOwner
    const connection = await this.traceEngineAuth.waitForApproval().finally(release)
    if (!connection) return false
    const provider = this.providerSettings.getProviderById(providerId)
    if (provider?.id !== 'trace-engine') throw new Error(`Provider ${providerId} not found`)
    this.providerSettings.setProviderById(providerId, { ...provider, ...connection })
    return true
  }

  cancelTraceEngineConnect(): void {
    this.releaseTraceEngineOwner()
    this.traceEngineAuth.cancel()
  }

  /** Closing or reloading the window skips Vue's unmount, so the request is also tied to it here. */
  private cancelTraceEngineConnectWith(owner: WebContents): () => void {
    this.releaseTraceEngineOwner()
    const cancel = () => this.cancelTraceEngineConnect()
    const onNavigation = (details: { isMainFrame: boolean; isSameDocument: boolean }) => {
      if (details.isMainFrame && !details.isSameDocument) cancel()
    }
    owner.once('destroyed', cancel)
    owner.on('did-start-navigation', onNavigation)
    const release = () => {
      owner.removeListener('destroyed', cancel)
      owner.removeListener('did-start-navigation', onNavigation)
    }
    this.releaseTraceEngineOwner = release
    return release
  }

  async getXaiGrokStatus(): Promise<XaiGrokAuthStatus> {
    return getGlobalXaiGrokAuth().getStatus()
  }

  async startXaiGrokDeviceLogin(): Promise<XaiGrokAuthStatus> {
    return getGlobalXaiGrokAuth().startDeviceLogin()
  }

  async cancelXaiGrokLogin(): Promise<XaiGrokAuthStatus> {
    return getGlobalXaiGrokAuth().cancelLogin()
  }

  async logoutXaiGrok(): Promise<XaiGrokAuthStatus> {
    return getGlobalXaiGrokAuth().logout()
  }

  async startGitHubCopilotLogin(providerId: string): Promise<boolean> {
    try {
      logger.info(
        '[GitHub Copilot][OAuth] Starting traditional OAuth login for provider:',
        providerId
      )

      logger.info('[GitHub Copilot][OAuth] Creating GitHub OAuth instance...')
      const provider = this.providerSettings.getProviderById(providerId)
      if (!provider) throw new Error(`Provider ${providerId} not found`)
      const githubOAuth = createGitHubCopilotOAuth(provider.copilotClientId)

      logger.info('[GitHub Copilot][OAuth] Starting OAuth login flow...')
      const authCode = await githubOAuth.startLogin()
      logger.info(
        '[GitHub Copilot][OAuth] OAuth login completed, auth code received:',
        authCode ? 'SUCCESS' : 'FAILED'
      )

      if (!authCode) {
        throw new Error('Failed to obtain authorization code')
      }

      logger.info('[GitHub Copilot][OAuth] Auth code received successfully')

      logger.info('[GitHub Copilot][OAuth] Exchanging auth code for access token...')
      const accessToken = await githubOAuth.exchangeCodeForToken(authCode)
      logger.info(
        '[GitHub Copilot][OAuth] Token exchange completed, access token received:',
        accessToken ? 'SUCCESS' : 'FAILED'
      )

      if (accessToken) {
        logger.info('[GitHub Copilot][OAuth] Access token received successfully')
      }

      await getGitHubCopilotToken(accessToken)
      this.saveGitHubCopilotCredential(provider, accessToken)
      logger.info('[GitHub Copilot][OAuth] Traditional OAuth login completed successfully')

      return true
    } catch (error) {
      console.error('[GitHub Copilot][OAuth][ERROR] Traditional OAuth login failed:')
      console.error(
        '[GitHub Copilot][OAuth][ERROR] Error type:',
        error instanceof Error ? error.constructor.name : typeof error
      )
      console.error(
        '[GitHub Copilot][OAuth][ERROR] Error message:',
        error instanceof Error ? error.message : error
      )
      if (error instanceof Error && error.stack) {
        console.error('[GitHub Copilot][OAuth][ERROR] Stack trace:', error.stack)
      }
      throw error
    }
  }

  async startOAuthLogin(providerId: string, config: OAuthConfig): Promise<boolean> {
    try {
      await this.startCallbackServer()

      const authCode = await this.startOAuthFlow(config)

      this.stopCallbackServer()

      const accessToken = await this.exchangeCodeForToken(authCode, config)

      const provider = this.providerSettings.getProviderById(providerId)
      if (provider) {
        provider.apiKey = accessToken
        this.providerSettings.setProviderById(providerId, provider)
      }

      return true
    } catch (error) {
      console.error('OAuth login failed:', error)
      this.stopCallbackServer()

      return false
    }
  }

  private async startCallbackServer(): Promise<void> {
    return new Promise((resolve, reject) => {
      this.callbackServer = http.createServer((req, res) => {
        const url = new URL(req.url!, `http://localhost:${this.callbackPort}`)

        logger.info('Callback server received request:', url.href)

        res.setHeader('Access-Control-Allow-Origin', '*')
        res.setHeader('Access-Control-Allow-Methods', 'GET, POST, OPTIONS')
        res.setHeader('Access-Control-Allow-Headers', 'Content-Type')

        if (url.pathname === '/auth/callback') {
          const code = url.searchParams.get('code')
          const error = url.searchParams.get('error')

          if (code) {
            res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
            res.end(`
              <!DOCTYPE html>
              <html>
              <head>
                <meta charset="utf-8">
                <title>Authorization Successful</title>
                <style>
                  body { font-family: Arial, sans-serif; text-align: center; padding: 50px; }
                  .success { color: #28a745; }
                </style>
              </head>
              <body>
                <h1 class="success">✅ Authorization Successful</h1>
                <p>You have successfully authorized GitHub Copilot access.</p>
                <p>You can close this window now.</p>
                <script>
                  setTimeout(() => {
                    window.close();
                  }, 3000);
                </script>
              </body>
              </html>
            `)

            this.handleServerCallback(code, null)
          } else if (error) {
            res.writeHead(400, { 'Content-Type': 'text/html; charset=utf-8' })
            res.end(`
              <!DOCTYPE html>
              <html>
              <head>
                <meta charset="utf-8">
                <title>Authorization Failed</title>
                <style>
                  body { font-family: Arial, sans-serif; text-align: center; padding: 50px; }
                  .error { color: #dc3545; }
                </style>
              </head>
              <body>
                <h1 class="error">❌ Authorization Failed</h1>
                <p>An error occurred during authorization: ${error}</p>
                <p>You can close this window and try again.</p>
              </body>
              </html>
            `)

            this.handleServerCallback(null, error)
          } else {
            res.writeHead(400, { 'Content-Type': 'text/plain' })
            res.end('Invalid callback request')
          }
        } else {
          res.writeHead(404, { 'Content-Type': 'text/plain' })
          res.end('Not found')
        }
      })

      this.callbackServer.listen(this.callbackPort, 'localhost', () => {
        logger.info(`OAuth callback server started on http://localhost:${this.callbackPort}`)
        resolve()
      })

      this.callbackServer.on('error', (error) => {
        console.error('Callback server error:', error)
        reject(error)
      })
    })
  }

  private stopCallbackServer(): void {
    if (this.callbackServer) {
      this.callbackServer.close()
      this.callbackServer = null
      logger.info('OAuth callback server stopped')
    }
  }

  private callbackResolve: ((value: string) => void) | null = null
  private callbackReject: ((reason?: Error) => void) | null = null

  private handleServerCallback(code: string | null, error: string | null): void {
    if (error) {
      console.error('OAuth server callback error:', error)
      this.callbackReject?.(new Error(`OAuth authorization failed: ${error}`))
    } else if (code) {
      logger.info('OAuth server callback success, received authorization code')
      this.callbackResolve?.(code)
    }

    this.callbackResolve = null
    this.callbackReject = null
  }

  private async startOAuthFlow(config: OAuthConfig): Promise<string> {
    return new Promise((resolve, reject) => {
      this.callbackResolve = resolve
      this.callbackReject = reject

      this.authWindow = new BrowserWindow({
        width: 500,
        height: 700,
        show: false,
        webPreferences: {
          nodeIntegration: false,
          contextIsolation: true
        },
        autoHideMenuBar: true,
        title: 'GitHub Authorization Login'
      })

      const authUrl = this.buildAuthUrl(config)
      logger.info('Opening OAuth URL:', authUrl)

      this.authWindow.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))

      this.authWindow.loadURL(authUrl)
      this.authWindow.show()

      this.authWindow.on('closed', () => {
        this.authWindow = null
        if (this.callbackReject) {
          this.callbackReject(new Error('User cancelled login'))
          this.callbackReject = null
          this.callbackResolve = null
        }
      })

      this.authWindow.webContents.on('did-fail-load', (_event, errorCode, errorDescription) => {
        console.error('OAuth page load failed:', errorCode, errorDescription)
        this.closeAuthWindow()
        if (this.callbackReject) {
          this.callbackReject(new Error(`Failed to load authorization page: ${errorDescription}`))
          this.callbackReject = null
          this.callbackResolve = null
        }
      })

      this.authWindow.webContents.on('did-navigate', (_event, navigationUrl) => {
        logger.info('OAuth window navigated to:', navigationUrl)
        if (navigationUrl.includes('deepchatai.cn/auth/github/callback')) {
          setTimeout(() => {
            this.closeAuthWindow()
          }, 2000)
        }
      })
    })
  }

  private buildAuthUrl(config: OAuthConfig): string {
    const params = new URLSearchParams({
      client_id: config.clientId,
      redirect_uri: config.redirectUri,
      response_type: config.responseType,
      scope: config.scope
    })

    return `${config.authUrl}?${params.toString()}`
  }

  private async exchangeCodeForToken(code: string, config: OAuthConfig): Promise<string> {
    const response = await fetch('https://github.com/login/oauth/access_token', {
      method: 'POST',
      headers: {
        Accept: 'application/json',
        'Content-Type': 'application/json',
        'User-Agent': 'DeepChat/1.0.0'
      },
      body: JSON.stringify({
        client_id: config.clientId,
        client_secret: config.clientSecret || process.env.GITHUB_CLIENT_SECRET,
        code: code,
        redirect_uri: config.redirectUri
      })
    })

    if (!response.ok) {
      throw new Error(`Token exchange failed: ${response.status} ${response.statusText}`)
    }

    const data = (await response.json()) as {
      access_token: string
      error?: string
      error_description?: string
    }

    if (data.error) {
      throw new Error(`Token exchange error: ${data.error_description || data.error}`)
    }

    return data.access_token
  }

  private closeAuthWindow(): void {
    if (this.authWindow && !this.authWindow.isDestroyed()) {
      this.authWindow.close()
      this.authWindow = null
    }
  }
}

export const GITHUB_COPILOT_OAUTH_CONFIG: OAuthConfig = {
  authUrl: 'https://github.com/login/oauth/authorize',
  redirectUri:
    import.meta.env.VITE_GITHUB_REDIRECT_URI || 'https://deepchatai.cn/auth/github/callback',
  clientId: import.meta.env.VITE_GITHUB_CLIENT_ID,
  clientSecret: import.meta.env.VITE_GITHUB_CLIENT_SECRET,
  scope: 'read:user read:org',
  responseType: 'code'
}

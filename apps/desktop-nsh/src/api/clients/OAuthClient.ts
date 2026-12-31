import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/oauth.events'
import * as routes from '@shared/contracts/routes/oauth.routes'
import type {
  ChatGPTAuthStatus,
  ChatGPTLogoutResult,
  XaiGrokAuthStatus
} from '@shared/contracts/routes'

import { getDeepchatBridge } from './core'

export function createOAuthClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function startGitHubCopilotLogin(providerId: string): Promise<boolean> {
    const result = await bridge.invoke(routes.oauthGithubCopilotStartLoginRoute.name, {
      providerId
    })
    return result.success
  }

  async function startGitHubCopilotDeviceFlowLogin(providerId: string): Promise<boolean> {
    const result = await bridge.invoke(routes.oauthGithubCopilotStartDeviceFlowLoginRoute.name, {
      providerId
    })
    return result.success
  }

  async function getChatGPTStatus(): Promise<ChatGPTAuthStatus> {
    const result = await bridge.invoke(routes.oauthChatGPTGetStatusRoute.name, {})
    return result.status
  }

  async function startChatGPTLogin(
    options: { requestPlanConsent?: boolean } = {}
  ): Promise<ChatGPTAuthStatus> {
    const result = await bridge.invoke(routes.oauthChatGPTStartLoginRoute.name, options)
    return result.status
  }

  async function reopenChatGPTBrowser(): Promise<ChatGPTAuthStatus> {
    const result = await bridge.invoke(routes.oauthChatGPTReopenBrowserRoute.name, {})
    return result.status
  }

  async function cancelChatGPTLogin(): Promise<ChatGPTAuthStatus> {
    const result = await bridge.invoke(routes.oauthChatGPTCancelLoginRoute.name, {})
    return result.status
  }

  async function logoutChatGPT(): Promise<ChatGPTLogoutResult> {
    return await bridge.invoke(routes.oauthChatGPTLogoutRoute.name, {})
  }

  async function dismissChatGPTNotice(notice: 'codexRetired'): Promise<ChatGPTAuthStatus> {
    const result = await bridge.invoke(routes.oauthChatGPTDismissNoticeRoute.name, { notice })
    return result.status
  }

  function onChatGPTStatusChanged(listener: (status: ChatGPTAuthStatus) => void): () => void {
    return bridge.on(events.oauthChatGPTStatusChangedEvent.name, (payload) => {
      listener(payload.status)
    })
  }

  async function connectTokenDance(): Promise<boolean> {
    const result = await bridge.invoke(routes.oauthTokenDanceConnectRoute.name, {})
    return result.success
  }

  async function cancelTokenDanceConnect(): Promise<void> {
    await bridge.invoke(routes.oauthTokenDanceCancelConnectRoute.name, {})
  }

  async function beginTraceEngineConnect(): Promise<string> {
    const result = await bridge.invoke(routes.oauthTraceEngineBeginConnectRoute.name, {})
    return result.userCode
  }

  async function finishTraceEngineConnect(providerId: 'trace-engine'): Promise<boolean> {
    const result = await bridge.invoke(routes.oauthTraceEngineFinishConnectRoute.name, {
      providerId
    })
    return result.success
  }

  async function cancelTraceEngineConnect(): Promise<void> {
    await bridge.invoke(routes.oauthTraceEngineCancelConnectRoute.name, {})
  }

  async function getXaiGrokStatus(): Promise<XaiGrokAuthStatus> {
    const result = await bridge.invoke(routes.oauthXaiGrokGetStatusRoute.name, {})
    return result.status
  }

  async function startXaiGrokDeviceLogin(): Promise<XaiGrokAuthStatus> {
    const result = await bridge.invoke(routes.oauthXaiGrokStartDeviceLoginRoute.name, {})
    return result.status
  }

  async function cancelXaiGrokLogin(): Promise<XaiGrokAuthStatus> {
    const result = await bridge.invoke(routes.oauthXaiGrokCancelLoginRoute.name, {})
    return result.status
  }

  async function logoutXaiGrok(): Promise<XaiGrokAuthStatus> {
    const result = await bridge.invoke(routes.oauthXaiGrokLogoutRoute.name, {})
    return result.status
  }

  function onXaiGrokStatusChanged(listener: (status: XaiGrokAuthStatus) => void): () => void {
    return bridge.on(events.oauthXaiGrokStatusChangedEvent.name, (payload) => {
      listener(payload.status)
    })
  }

  return {
    startGitHubCopilotLogin,
    startGitHubCopilotDeviceFlowLogin,
    getChatGPTStatus,
    startChatGPTLogin,
    reopenChatGPTBrowser,
    cancelChatGPTLogin,
    logoutChatGPT,
    dismissChatGPTNotice,
    onChatGPTStatusChanged,
    connectTokenDance,
    cancelTokenDanceConnect,
    beginTraceEngineConnect,
    finishTraceEngineConnect,
    cancelTraceEngineConnect,
    getXaiGrokStatus,
    startXaiGrokDeviceLogin,
    cancelXaiGrokLogin,
    logoutXaiGrok,
    onXaiGrokStatusChanged
  }
}

export type OAuthClient = ReturnType<typeof createOAuthClient>

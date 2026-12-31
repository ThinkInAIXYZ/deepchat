import { type EntityId, defineRouteContract, type } from '../common'
import type { ChatGPTAuthStatus } from '../../types/chatgpt'
import type { XaiGrokAuthStatus } from '../../types/xai-grok'

export type { ChatGPTAuthStatus, ChatGPTLogoutResult } from '../../types/chatgpt'

export type { XaiGrokAuthStatus } from '../../types/xai-grok'

type OAuthLoginResult = { success: boolean }

type ChatGPTStatusResult = { status: ChatGPTAuthStatus }

type XaiGrokStatusResult = { status: XaiGrokAuthStatus }

export const oauthGithubCopilotStartLoginRoute = defineRouteContract({
  name: 'oauth.githubCopilot.startLogin',
  input: type<{ providerId: EntityId }>(),
  output: type<OAuthLoginResult>()
})

export const oauthGithubCopilotStartDeviceFlowLoginRoute = defineRouteContract({
  name: 'oauth.githubCopilot.startDeviceFlowLogin',
  input: type<{ providerId: EntityId }>(),
  output: type<OAuthLoginResult>()
})

export const oauthChatGPTGetStatusRoute = defineRouteContract({
  name: 'oauth.chatgpt.getStatus',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<ChatGPTStatusResult>()
})

export const oauthChatGPTStartLoginRoute = defineRouteContract({
  name: 'oauth.chatgpt.startLogin',
  acceptsEmptyInput: true,
  input: type<{ requestPlanConsent?: boolean }>(),
  output: type<ChatGPTStatusResult>()
})

export const oauthChatGPTReopenBrowserRoute = defineRouteContract({
  name: 'oauth.chatgpt.reopenBrowser',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<ChatGPTStatusResult>()
})

export const oauthChatGPTCancelLoginRoute = defineRouteContract({
  name: 'oauth.chatgpt.cancelLogin',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<ChatGPTStatusResult>()
})

export const oauthChatGPTLogoutRoute = defineRouteContract({
  name: 'oauth.chatgpt.logout',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ status: ChatGPTAuthStatus; revocationConfirmed: boolean }>()
})

export const oauthChatGPTDismissNoticeRoute = defineRouteContract({
  name: 'oauth.chatgpt.dismissNotice',
  input: type<{ notice: 'codexRetired' }>(),
  output: type<ChatGPTStatusResult>()
})

export const oauthTokenDanceConnectRoute = defineRouteContract({
  name: 'oauth.tokenDance.connect',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<OAuthLoginResult>()
})

export const oauthTokenDanceCancelConnectRoute = defineRouteContract({
  name: 'oauth.tokenDance.cancelConnect',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<Record<string, never>>()
})

export const oauthTraceEngineBeginConnectRoute = defineRouteContract({
  name: 'oauth.traceEngine.beginConnect',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ userCode: string }>()
})

export const oauthTraceEngineFinishConnectRoute = defineRouteContract({
  name: 'oauth.traceEngine.finishConnect',
  input: type<{ providerId: 'trace-engine' }>(),
  output: type<OAuthLoginResult>()
})

export const oauthTraceEngineCancelConnectRoute = defineRouteContract({
  name: 'oauth.traceEngine.cancelConnect',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<Record<string, never>>()
})

export const oauthXaiGrokGetStatusRoute = defineRouteContract({
  name: 'oauth.xaiGrok.getStatus',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<XaiGrokStatusResult>()
})

export const oauthXaiGrokStartDeviceLoginRoute = defineRouteContract({
  name: 'oauth.xaiGrok.startDeviceLogin',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<XaiGrokStatusResult>()
})

export const oauthXaiGrokCancelLoginRoute = defineRouteContract({
  name: 'oauth.xaiGrok.cancelLogin',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<XaiGrokStatusResult>()
})

export const oauthXaiGrokLogoutRoute = defineRouteContract({
  name: 'oauth.xaiGrok.logout',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<XaiGrokStatusResult>()
})

import { type TimestampMs, defineEventContract, type } from '../common'
import type { ChatGPTAuthStatus, XaiGrokAuthStatus } from '../routes/oauth.routes'

export const oauthChatGPTStatusChangedEvent = defineEventContract({
  name: 'oauth.chatgpt.statusChanged',
  payload: type<{ status: ChatGPTAuthStatus; version: TimestampMs }>()
})

export const oauthXaiGrokStatusChangedEvent = defineEventContract({
  name: 'oauth.xaiGrok.statusChanged',
  payload: type<{ status: XaiGrokAuthStatus; version: TimestampMs }>()
})

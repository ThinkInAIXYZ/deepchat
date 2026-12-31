import type {
  PairableRemoteChannel,
  RemoteBindingSummary,
  RemoteChannel,
  RemoteChannelDescriptor,
  RemoteChannelSettings,
  RemoteChannelStatus,
  FeishuAuthResult,
  FeishuAuthSession,
  FeishuInstallResult,
  FeishuInstallSession,
  RemotePairingSnapshot,
  TelegramRemoteStatus,
  WeixinIlinkLoginResult,
  WeixinIlinkLoginSession,
  WeixinIlinkRemoteStatus
} from '@shared/types/remote'
import { defineRouteContract, type } from '../common'

export type RemoteControlRouteChannel = 'telegram' | 'feishu' | 'qqbot' | 'discord' | 'weixin-ilink'

export type RemoteControlRoutePairableChannel = 'telegram' | 'feishu' | 'qqbot' | 'discord'

type FeishuAuthSessionContract = {
  sessionKey: string
  authUrl: string | null
  redirectUri: string
  expiresAt: number
  message?: string
  messageKey?: string
}

type FeishuAuthResultContract = {
  authorized: boolean
  openId: string | null
  unionId?: string
  name?: string
  message?: string
  messageKey?: string
}

type FeishuInstallSessionContract = {
  sessionKey: string
  installUrl: string
  userCode: string
  expiresAt: number
  intervalMs: number
  message?: string
  messageKey?: string
}

type FeishuInstallResultContract = {
  installed: boolean
  brand: 'feishu' | 'lark' | null
  appId: string | null
  openId?: string
  message?: string
  messageKey?: string
}

export const remoteControlListChannelsRoute = defineRouteContract({
  name: 'remoteControl.listChannels',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ channels: RemoteChannelDescriptor[] }>()
})

export const remoteControlGetChannelSettingsRoute = defineRouteContract({
  name: 'remoteControl.getChannelSettings',
  input: type<{ channel: RemoteControlRouteChannel }>(),
  output: type<{ settings: RemoteChannelSettings }>()
})

export const remoteControlSaveChannelSettingsRoute = defineRouteContract({
  name: 'remoteControl.saveChannelSettings',
  input: type<{ channel: RemoteControlRouteChannel; settings: RemoteChannelSettings }>(),
  output: type<{ settings: RemoteChannelSettings }>()
})

export const remoteControlGetChannelStatusRoute = defineRouteContract({
  name: 'remoteControl.getChannelStatus',
  input: type<{ channel: RemoteControlRouteChannel }>(),
  output: type<{ status: RemoteChannelStatus }>()
})

export const remoteControlGetChannelBindingsRoute = defineRouteContract({
  name: 'remoteControl.getChannelBindings',
  input: type<{ channel: RemoteControlRouteChannel }>(),
  output: type<{ bindings: RemoteBindingSummary[] }>()
})

export const remoteControlRemoveChannelBindingRoute = defineRouteContract({
  name: 'remoteControl.removeChannelBinding',
  input: type<{ channel: RemoteControlRouteChannel; endpointKey: string }>(),
  output: type<{ removed: true }>()
})

export const remoteControlRemoveChannelPrincipalRoute = defineRouteContract({
  name: 'remoteControl.removeChannelPrincipal',
  input: type<{ channel: RemoteControlRoutePairableChannel; principalId: string }>(),
  output: type<{ removed: true }>()
})

export const remoteControlGetChannelPairingSnapshotRoute = defineRouteContract({
  name: 'remoteControl.getChannelPairingSnapshot',
  input: type<{ channel: RemoteControlRoutePairableChannel }>(),
  output: type<{ snapshot: RemotePairingSnapshot }>()
})

export const remoteControlCreateChannelPairCodeRoute = defineRouteContract({
  name: 'remoteControl.createChannelPairCode',
  input: type<{ channel: RemoteControlRoutePairableChannel }>(),
  output: type<{ code: string; expiresAt: number }>()
})

export const remoteControlClearChannelPairCodeRoute = defineRouteContract({
  name: 'remoteControl.clearChannelPairCode',
  input: type<{ channel: RemoteControlRoutePairableChannel }>(),
  output: type<{ cleared: true }>()
})

export const remoteControlGetTelegramStatusRoute = defineRouteContract({
  name: 'remoteControl.getTelegramStatus',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ status: TelegramRemoteStatus }>()
})

export const remoteControlStartFeishuAuthRoute = defineRouteContract({
  name: 'remoteControl.startFeishuAuth',
  acceptsEmptyInput: true,
  input: type<{
    brand?: 'feishu' | 'lark'
    appId?: string
    appSecret?: string
    redirectUri?: string
  }>(),
  output: type<{ session: FeishuAuthSessionContract }>()
})

export const remoteControlWaitForFeishuAuthRoute = defineRouteContract({
  name: 'remoteControl.waitForFeishuAuth',
  input: type<{ sessionKey: string; timeoutMs?: number }>(),
  output: type<{ result: FeishuAuthResultContract }>()
})

export const remoteControlCancelFeishuAuthRoute = defineRouteContract({
  name: 'remoteControl.cancelFeishuAuth',
  input: type<{ sessionKey: string }>(),
  output: type<{ cancelled: true }>()
})

export const remoteControlStartFeishuInstallRoute = defineRouteContract({
  name: 'remoteControl.startFeishuInstall',
  acceptsEmptyInput: true,
  input: type<{ brand?: 'feishu' | 'lark' }>(),
  output: type<{ session: FeishuInstallSessionContract }>()
})

export const remoteControlWaitForFeishuInstallRoute = defineRouteContract({
  name: 'remoteControl.waitForFeishuInstall',
  input: type<{ sessionKey: string; timeoutMs?: number }>(),
  output: type<{ result: FeishuInstallResultContract }>()
})

export const remoteControlCancelFeishuInstallRoute = defineRouteContract({
  name: 'remoteControl.cancelFeishuInstall',
  input: type<{ sessionKey: string }>(),
  output: type<{ cancelled: true }>()
})

export const remoteControlGetWeixinIlinkStatusRoute = defineRouteContract({
  name: 'remoteControl.getWeixinIlinkStatus',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ status: WeixinIlinkRemoteStatus }>()
})

export const remoteControlStartWeixinIlinkLoginRoute = defineRouteContract({
  name: 'remoteControl.startWeixinIlinkLogin',
  acceptsEmptyInput: true,
  input: type<{ force?: boolean }>(),
  output: type<{ session: WeixinIlinkLoginSession }>()
})

export const remoteControlWaitForWeixinIlinkLoginRoute = defineRouteContract({
  name: 'remoteControl.waitForWeixinIlinkLogin',
  input: type<{ sessionKey: string; timeoutMs?: number }>(),
  output: type<{ result: WeixinIlinkLoginResult }>()
})

export const remoteControlRemoveWeixinIlinkAccountRoute = defineRouteContract({
  name: 'remoteControl.removeWeixinIlinkAccount',
  input: type<{ accountId: string }>(),
  output: type<{ removed: true }>()
})

export const remoteControlRestartWeixinIlinkAccountRoute = defineRouteContract({
  name: 'remoteControl.restartWeixinIlinkAccount',
  input: type<{ accountId: string }>(),
  output: type<{ restarted: true }>()
})

const _channelTypeCheck: RemoteControlRouteChannel extends RemoteChannel ? true : never = true

const _pairableChannelTypeCheck: RemoteControlRoutePairableChannel extends PairableRemoteChannel
  ? true
  : never = true

void _channelTypeCheck
void _pairableChannelTypeCheck

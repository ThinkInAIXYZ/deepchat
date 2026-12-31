import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as routes from '@shared/contracts/routes/remote-control.routes'
import type {
  ChannelSettingsMap,
  PairableRemoteChannel,
  RemoteChannel,
  RemoteChannelSettings
} from '@shared/types/remote'
import { getDeepchatBridge } from './core'

export function createRemoteControlClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function listRemoteChannels() {
    const result = await bridge.invoke(routes.remoteControlListChannelsRoute.name, {})
    return result.channels
  }

  async function getChannelSettings<T extends RemoteChannel>(
    channel: T
  ): Promise<ChannelSettingsMap[T]> {
    const result = await bridge.invoke(routes.remoteControlGetChannelSettingsRoute.name, {
      channel
    })
    return result.settings as ChannelSettingsMap[T]
  }

  async function saveChannelSettings<T extends RemoteChannel>(
    channel: T,
    settings: ChannelSettingsMap[T]
  ): Promise<ChannelSettingsMap[T]> {
    const result = await bridge.invoke(routes.remoteControlSaveChannelSettingsRoute.name, {
      channel,
      settings
    })
    return result.settings as ChannelSettingsMap[T]
  }

  async function getChannelStatus(channel: RemoteChannel) {
    const result = await bridge.invoke(routes.remoteControlGetChannelStatusRoute.name, { channel })
    return result.status
  }

  async function getChannelBindings(channel: RemoteChannel) {
    const result = await bridge.invoke(routes.remoteControlGetChannelBindingsRoute.name, {
      channel
    })
    return result.bindings
  }

  async function removeChannelBinding(channel: RemoteChannel, endpointKey: string) {
    await bridge.invoke(routes.remoteControlRemoveChannelBindingRoute.name, {
      channel,
      endpointKey
    })
  }

  async function removeChannelPrincipal(channel: PairableRemoteChannel, principalId: string) {
    await bridge.invoke(routes.remoteControlRemoveChannelPrincipalRoute.name, {
      channel,
      principalId
    })
  }

  async function getChannelPairingSnapshot(channel: PairableRemoteChannel) {
    const result = await bridge.invoke(routes.remoteControlGetChannelPairingSnapshotRoute.name, {
      channel
    })
    return result.snapshot
  }

  async function createChannelPairCode(channel: PairableRemoteChannel) {
    return await bridge.invoke(routes.remoteControlCreateChannelPairCodeRoute.name, { channel })
  }

  async function clearChannelPairCode(channel: PairableRemoteChannel) {
    await bridge.invoke(routes.remoteControlClearChannelPairCodeRoute.name, { channel })
  }

  async function getTelegramStatus() {
    const result = await bridge.invoke(routes.remoteControlGetTelegramStatusRoute.name, {})
    return result.status
  }

  async function startFeishuAuth(input?: {
    brand?: 'feishu' | 'lark'
    appId?: string
    appSecret?: string
    redirectUri?: string
  }) {
    const result = await bridge.invoke(routes.remoteControlStartFeishuAuthRoute.name, input ?? {})
    return result.session
  }

  async function waitForFeishuAuth(input: { sessionKey: string; timeoutMs?: number }) {
    const result = await bridge.invoke(routes.remoteControlWaitForFeishuAuthRoute.name, input)
    return result.result
  }

  async function cancelFeishuAuth(sessionKey: string) {
    await bridge.invoke(routes.remoteControlCancelFeishuAuthRoute.name, { sessionKey })
  }

  async function startFeishuInstall(input?: { brand?: 'feishu' | 'lark' }) {
    const result = await bridge.invoke(
      routes.remoteControlStartFeishuInstallRoute.name,
      input ?? {}
    )
    return result.session
  }

  async function waitForFeishuInstall(input: { sessionKey: string; timeoutMs?: number }) {
    const result = await bridge.invoke(routes.remoteControlWaitForFeishuInstallRoute.name, input)
    return result.result
  }

  async function cancelFeishuInstall(sessionKey: string) {
    await bridge.invoke(routes.remoteControlCancelFeishuInstallRoute.name, { sessionKey })
  }

  async function getWeixinIlinkStatus() {
    const result = await bridge.invoke(routes.remoteControlGetWeixinIlinkStatusRoute.name, {})
    return result.status
  }

  async function startWeixinIlinkLogin(input?: { force?: boolean }) {
    const result = await bridge.invoke(
      routes.remoteControlStartWeixinIlinkLoginRoute.name,
      input ?? {}
    )
    return result.session
  }

  async function waitForWeixinIlinkLogin(input: { sessionKey: string; timeoutMs?: number }) {
    const result = await bridge.invoke(routes.remoteControlWaitForWeixinIlinkLoginRoute.name, input)
    return result.result
  }

  async function removeWeixinIlinkAccount(accountId: string) {
    await bridge.invoke(routes.remoteControlRemoveWeixinIlinkAccountRoute.name, { accountId })
  }

  async function restartWeixinIlinkAccount(accountId: string) {
    await bridge.invoke(routes.remoteControlRestartWeixinIlinkAccountRoute.name, { accountId })
  }

  return {
    listRemoteChannels,
    getChannelSettings,
    saveChannelSettings,
    getChannelStatus,
    getChannelBindings,
    removeChannelBinding,
    removeChannelPrincipal,
    getChannelPairingSnapshot,
    createChannelPairCode,
    clearChannelPairCode,
    getTelegramStatus,
    startFeishuAuth,
    waitForFeishuAuth,
    cancelFeishuAuth,
    startFeishuInstall,
    waitForFeishuInstall,
    cancelFeishuInstall,
    getWeixinIlinkStatus,
    startWeixinIlinkLogin,
    waitForWeixinIlinkLogin,
    removeWeixinIlinkAccount,
    restartWeixinIlinkAccount
  }
}

export type RemoteControlClient = ReturnType<typeof createRemoteControlClient>
export type RemoteControlClientSettings = RemoteChannelSettings

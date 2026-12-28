import { permissionReplyCode } from '../conversation/interaction'
import type { PairableRemoteChannel, RemoteChannel } from '@shared/types/remote'
import type { SettingsStore } from '@/config/settingsStore'
import {
  REMOTE_CONTROL_SETTING_KEY,
  TELEGRAM_AGENT_MENU_TTL_MS,
  TELEGRAM_INTERACTION_CALLBACK_TTL_MS,
  TELEGRAM_MODEL_MENU_TTL_MS,
  buildDiscordPairingSnapshot,
  buildQQBotPairingSnapshot,
  normalizeRemoteControlConfig,
  createPairCode,
  createTelegramCallbackToken,
  buildFeishuPairingSnapshot,
  buildTelegramEndpointKey,
  buildTelegramPairingSnapshot,
  parseWeixinIlinkEndpointKey,
  type DiscordPairingState,
  type DiscordRemoteRuntimeConfig,
  type FeishuPairingState,
  type FeishuRemoteRuntimeConfig,
  type QQBotPairingState,
  type QQBotRemoteRuntimeConfig,
  type RemoteControlConfig,
  type RemoteEndpointBinding,
  type RemoteEndpointBindingMeta,
  type RemotePendingInteraction,
  type TelegramAgentMenuState,
  type TelegramAgentOption,
  type TelegramInboundEvent,
  type TelegramPendingInteractionState,
  type TelegramModelMenuState,
  type TelegramPairingState,
  type TelegramRemoteRuntimeConfig,
  type WeixinIlinkAccountRuntimeConfig,
  type WeixinIlinkRemoteRuntimeConfig
} from '../types'

const remoteChannels = ['telegram', 'feishu', 'qqbot', 'discord', 'weixin-ilink'] as const

export interface RemoteDeliveryState<MessageId = string | number | null> {
  sourceMessageId: string
  segments: Array<{
    key: string
    kind: 'process' | 'answer' | 'terminal'
    messageIds: MessageId[]
    lastText: string
    /** Edits of the last message, for channels that allow only a number of them. */
    edits?: { count: number; editedAt: number }
  }>
}

function copyDeliveryState(state: RemoteDeliveryState): RemoteDeliveryState {
  return {
    sourceMessageId: state.sourceMessageId,
    segments: state.segments.map((segment) => ({
      key: segment.key,
      kind: segment.kind,
      messageIds: [...segment.messageIds],
      lastText: segment.lastText,
      ...(segment.edits ? { edits: { ...segment.edits } } : {})
    }))
  }
}

class CallbackStates<T extends { createdAt: number; endpointKey: string }> {
  private readonly states = new Map<string, T>()

  constructor(private readonly ttlMs: number) {}

  create(endpointKey: string, makeState: () => T): string {
    this.clearExpired()
    this.clearEndpoint(endpointKey)
    const token = createTelegramCallbackToken()
    this.states.set(token, makeState())
    return token
  }

  get(token: string, ttlMs: number): T | null {
    this.clearExpired()
    const state = this.states.get(token)
    if (!state) return null
    if (Date.now() - state.createdAt > ttlMs) {
      this.delete(token)
      return null
    }
    return state
  }

  delete(token: string): void {
    this.states.delete(token)
  }

  clearEndpoint(endpointKey: string): void {
    for (const [token, state] of this.states) {
      if (state.endpointKey === endpointKey) this.delete(token)
    }
  }

  clear(): void {
    this.states.clear()
  }

  private clearExpired(): void {
    const now = Date.now()
    for (const [token, state] of this.states) {
      if (now - state.createdAt > this.ttlMs) this.delete(token)
    }
  }
}

export class RemoteBindingStore {
  private readonly activeEvents = new Map<string, string>()
  private readonly sessionSnapshots = new Map<string, string[]>()
  private readonly modelMenuStates = new CallbackStates<TelegramModelMenuState>(
    TELEGRAM_MODEL_MENU_TTL_MS
  )
  private readonly agentMenuStates = new CallbackStates<TelegramAgentMenuState>(
    TELEGRAM_AGENT_MENU_TTL_MS
  )
  private readonly pendingInteractionStates = new CallbackStates<TelegramPendingInteractionState>(
    TELEGRAM_INTERACTION_CALLBACK_TTL_MS
  )
  private readonly remoteDeliveryStates = new Map<string, RemoteDeliveryState>()

  constructor(private readonly settings: Pick<SettingsStore, 'get' | 'set'>) {}

  getConfig(): RemoteControlConfig {
    return normalizeRemoteControlConfig(
      this.settings.get<RemoteControlConfig>(REMOTE_CONTROL_SETTING_KEY)
    )
  }

  getChannelConfig<K extends PairableRemoteChannel>(channel: K): RemoteControlConfig[K]
  getChannelConfig(channel: 'weixin-ilink'): WeixinIlinkRemoteRuntimeConfig
  getChannelConfig(channel: RemoteChannel): RemoteControlConfig[keyof RemoteControlConfig]
  getChannelConfig(channel: RemoteChannel) {
    const config = this.getConfig()
    return channel === 'weixin-ilink' ? config.weixinIlink : config[channel]
  }

  getTelegramConfig(): TelegramRemoteRuntimeConfig {
    return this.getChannelConfig('telegram')
  }

  getFeishuConfig(): FeishuRemoteRuntimeConfig {
    return this.getChannelConfig('feishu')
  }

  getQQBotConfig(): QQBotRemoteRuntimeConfig {
    return this.getChannelConfig('qqbot')
  }

  getDiscordConfig(): DiscordRemoteRuntimeConfig {
    return this.getChannelConfig('discord')
  }

  getWeixinIlinkConfig(): WeixinIlinkRemoteRuntimeConfig {
    return this.getChannelConfig('weixin-ilink')
  }

  private updateChannelConfig<K extends keyof RemoteControlConfig>(
    key: K,
    updater: (config: RemoteControlConfig[K]) => RemoteControlConfig[K]
  ): RemoteControlConfig[K] {
    const current = this.getConfig()
    const next = normalizeRemoteControlConfig({ ...current, [key]: updater(current[key]) })
    this.settings.set(REMOTE_CONTROL_SETTING_KEY, next)
    return next[key]
  }

  updateTelegramConfig(
    updater: (config: TelegramRemoteRuntimeConfig) => TelegramRemoteRuntimeConfig
  ): TelegramRemoteRuntimeConfig {
    return this.updateChannelConfig('telegram', updater)
  }

  updateFeishuConfig(
    updater: (config: FeishuRemoteRuntimeConfig) => FeishuRemoteRuntimeConfig
  ): FeishuRemoteRuntimeConfig {
    return this.updateChannelConfig('feishu', updater)
  }

  updateQQBotConfig(
    updater: (config: QQBotRemoteRuntimeConfig) => QQBotRemoteRuntimeConfig
  ): QQBotRemoteRuntimeConfig {
    return this.updateChannelConfig('qqbot', updater)
  }

  updateDiscordConfig(
    updater: (config: DiscordRemoteRuntimeConfig) => DiscordRemoteRuntimeConfig
  ): DiscordRemoteRuntimeConfig {
    return this.updateChannelConfig('discord', updater)
  }

  updateWeixinIlinkConfig(
    updater: (config: WeixinIlinkRemoteRuntimeConfig) => WeixinIlinkRemoteRuntimeConfig
  ): WeixinIlinkRemoteRuntimeConfig {
    return this.updateChannelConfig('weixinIlink', updater)
  }

  getEndpointKey(
    target: { chatId: number; messageThreadId?: number } | TelegramInboundEvent
  ): string {
    return buildTelegramEndpointKey(target.chatId, target.messageThreadId ?? 0)
  }

  getBinding(endpointKey: string): RemoteEndpointBinding | null {
    const channel = this.resolveChannelFromEndpointKey(endpointKey)
    if (!channel) {
      return null
    }

    return this.getChannelBindings(channel)[endpointKey] ?? null
  }

  setBinding(endpointKey: string, sessionId: string, meta?: RemoteEndpointBindingMeta): void {
    const resolvedChannel = this.resolveChannelFromEndpointKey(endpointKey)
    if (!resolvedChannel) {
      return
    }

    const bind = (bindings: Record<string, RemoteEndpointBinding>) => {
      const bindingMeta = meta ?? bindings[endpointKey]?.meta
      return {
        ...bindings,
        [endpointKey]: {
          sessionId,
          updatedAt: Date.now(),
          meta: bindingMeta ? { ...bindingMeta, channel: resolvedChannel } : undefined
        }
      }
    }
    if (resolvedChannel === 'weixin-ilink') {
      const parsed = parseWeixinIlinkEndpointKey(endpointKey)
      if (!parsed) return
      this.updateWeixinIlinkAccount(parsed.accountId, (account) => ({
        ...account,
        bindings: bind(account.bindings)
      }))
      this.clearTransientStateForEndpoint(endpointKey)
      return
    }

    this.updateBindings(resolvedChannel, bind)
    this.activeEvents.delete(endpointKey)
    this.modelMenuStates.clearEndpoint(endpointKey)
    this.agentMenuStates.clearEndpoint(endpointKey)
    this.pendingInteractionStates.clearEndpoint(endpointKey)
    this.clearRemoteDeliveryState(endpointKey)
  }

  clearBinding(endpointKey: string): void {
    const channel = this.resolveChannelFromEndpointKey(endpointKey)
    if (!channel) {
      return
    }

    if (channel === 'weixin-ilink') {
      const parsed = parseWeixinIlinkEndpointKey(endpointKey)
      if (!parsed) {
        return
      }

      this.updateWeixinIlinkAccount(parsed.accountId, (account) => {
        const nextBindings = { ...account.bindings }
        delete nextBindings[endpointKey]
        return {
          ...account,
          bindings: nextBindings
        }
      })
      this.clearTransientStateForEndpoint(endpointKey)
      return
    }

    this.updateBindings(channel, (bindings) => {
      const nextBindings = { ...bindings }
      delete nextBindings[endpointKey]
      return nextBindings
    })
    this.clearTransientStateForEndpoint(endpointKey)
  }

  listBindings(channel?: RemoteChannel): Array<{
    endpointKey: string
    binding: RemoteEndpointBinding
  }> {
    const channels = channel === undefined ? remoteChannels : [channel]
    return channels.flatMap((key) =>
      Object.entries(this.getChannelBindings(key)).map(([endpointKey, binding]) => ({
        endpointKey,
        binding
      }))
    )
  }

  clearBindings(channel?: RemoteChannel): number {
    const entries = this.listBindings(channel)
    const channels =
      channel !== undefined && remoteChannels.includes(channel) ? [channel] : remoteChannels
    for (const key of channels) {
      if (key === 'weixin-ilink') {
        this.updateWeixinIlinkConfig((config) => ({
          ...config,
          accounts: config.accounts.map((account) => ({ ...account, bindings: {} }))
        }))
      } else {
        this.updateBindings(key, () => ({}))
      }
    }

    for (const { endpointKey } of entries) {
      this.clearTransientStateForEndpoint(endpointKey)
    }

    if (channel === undefined) {
      this.modelMenuStates.clear()
      this.agentMenuStates.clear()
    }

    return entries.length
  }

  countBindings(channel?: RemoteChannel): number {
    return this.listBindings(channel).length
  }

  getPollOffset(): number {
    return this.getTelegramConfig().pollOffset
  }

  setPollOffset(offset: number): void {
    this.updateTelegramConfig((config) => ({
      ...config,
      pollOffset: Math.max(0, Math.trunc(offset))
    }))
  }

  getAllowedUserIds(): number[] {
    return this.getTelegramConfig().allowlist
  }

  getTelegramDefaultAgentId(): string {
    return this.getTelegramConfig().defaultAgentId
  }

  getTelegramDefaultWorkdir(): string {
    return this.getTelegramConfig().defaultWorkdir
  }

  getDefaultAgentId(): string {
    return this.getTelegramDefaultAgentId()
  }

  getFeishuDefaultAgentId(): string {
    return this.getFeishuConfig().defaultAgentId
  }

  getFeishuDefaultWorkdir(): string {
    return this.getFeishuConfig().defaultWorkdir
  }

  getQQBotDefaultAgentId(): string {
    return this.getQQBotConfig().defaultAgentId
  }

  getQQBotDefaultWorkdir(): string {
    return this.getQQBotConfig().defaultWorkdir
  }

  getDiscordDefaultAgentId(): string {
    return this.getDiscordConfig().defaultAgentId
  }

  getDiscordDefaultWorkdir(): string {
    return this.getDiscordConfig().defaultWorkdir
  }

  getWeixinIlinkDefaultAgentId(): string {
    return this.getWeixinIlinkConfig().defaultAgentId
  }

  getWeixinIlinkDefaultWorkdir(): string {
    return this.getWeixinIlinkConfig().defaultWorkdir
  }

  getWeixinIlinkAccounts(): WeixinIlinkAccountRuntimeConfig[] {
    return this.getWeixinIlinkConfig().accounts.map((account) => ({
      ...account,
      bindings: { ...account.bindings }
    }))
  }

  getWeixinIlinkAccount(accountId: string): WeixinIlinkAccountRuntimeConfig | null {
    const normalizedAccountId = accountId.trim()
    if (!normalizedAccountId) {
      return null
    }

    const account = this.getWeixinIlinkConfig().accounts.find(
      (entry) => entry.accountId === normalizedAccountId
    )
    return account
      ? {
          ...account,
          bindings: { ...account.bindings }
        }
      : null
  }

  upsertWeixinIlinkAccount(
    input: Pick<
      WeixinIlinkAccountRuntimeConfig,
      'accountId' | 'ownerUserId' | 'baseUrl' | 'botToken'
    > &
      Partial<
        Pick<
          WeixinIlinkAccountRuntimeConfig,
          'enabled' | 'syncCursor' | 'lastFatalError' | 'bindings'
        >
      >
  ): WeixinIlinkAccountRuntimeConfig {
    const normalizedAccountId = input.accountId.trim()
    const normalizedOwnerUserId = input.ownerUserId.trim()
    if (!normalizedAccountId || !normalizedOwnerUserId) {
      throw new Error('Weixin iLink accountId and ownerUserId are required.')
    }

    let nextAccount: WeixinIlinkAccountRuntimeConfig | null = null
    this.updateWeixinIlinkConfig((config) => {
      const accounts = [...config.accounts]
      const existingIndex = accounts.findIndex(
        (account) => account.accountId === normalizedAccountId
      )
      const existing = existingIndex >= 0 ? accounts[existingIndex] : null
      const merged: WeixinIlinkAccountRuntimeConfig = {
        accountId: normalizedAccountId,
        ownerUserId: normalizedOwnerUserId,
        baseUrl: input.baseUrl.trim() || existing?.baseUrl || 'https://ilinkai.weixin.qq.com',
        botToken: input.botToken.trim() || existing?.botToken || '',
        enabled: input.enabled ?? existing?.enabled ?? true,
        syncCursor: input.syncCursor ?? existing?.syncCursor ?? '',
        lastFatalError: input.lastFatalError ?? existing?.lastFatalError ?? null,
        bindings: input.bindings ?? existing?.bindings ?? {}
      }

      if (existingIndex >= 0) {
        accounts[existingIndex] = merged
      } else {
        accounts.push(merged)
      }

      nextAccount = merged
      return {
        ...config,
        accounts: accounts.sort((left, right) => left.accountId.localeCompare(right.accountId))
      }
    })

    return nextAccount!
  }

  updateWeixinIlinkAccount(
    accountId: string,
    updater: (account: WeixinIlinkAccountRuntimeConfig) => WeixinIlinkAccountRuntimeConfig
  ): WeixinIlinkAccountRuntimeConfig | null {
    const normalizedAccountId = accountId.trim()
    if (!normalizedAccountId) {
      return null
    }

    let updatedAccount: WeixinIlinkAccountRuntimeConfig | null = null
    this.updateWeixinIlinkConfig((config) => {
      const index = config.accounts.findIndex(
        (account) => account.accountId === normalizedAccountId
      )
      if (index < 0) {
        return config
      }

      const nextAccounts = [...config.accounts]
      const nextAccount = updater(nextAccounts[index])
      updatedAccount = nextAccount
      nextAccounts[index] = nextAccount
      return {
        ...config,
        accounts: nextAccounts.sort((left, right) => left.accountId.localeCompare(right.accountId))
      }
    })

    return updatedAccount
  }

  removeWeixinIlinkAccount(accountId: string): void {
    const normalizedAccountId = accountId.trim()
    if (!normalizedAccountId) {
      return
    }

    const bindings = this.getWeixinIlinkBindingsForAccount(normalizedAccountId)

    this.updateWeixinIlinkConfig((config) => ({
      ...config,
      accounts: config.accounts.filter((account) => account.accountId !== normalizedAccountId)
    }))

    for (const [endpointKey] of Object.entries(bindings)) {
      this.clearTransientStateForEndpoint(endpointKey)
    }
  }

  isAllowedUser(userId: number | null | undefined): boolean {
    if (!userId) {
      return false
    }
    return this.getAllowedUserIds().includes(userId)
  }

  addAllowedUser(userId: number): void {
    this.updateTelegramConfig((config) => ({
      ...config,
      allowlist: Array.from(new Set([...config.allowlist, userId])).sort(
        (left, right) => left - right
      )
    }))
  }

  removeAllowedUser(userId: number): void {
    this.updateTelegramConfig((config) => ({
      ...config,
      allowlist: config.allowlist.filter((entry) => entry !== userId)
    }))
  }

  getFeishuPairedUserOpenIds(): string[] {
    return this.getFeishuConfig().pairedUserOpenIds
  }

  isFeishuPairedUser(openId: string | null | undefined): boolean {
    if (!openId) {
      return false
    }
    return this.getFeishuPairedUserOpenIds().includes(openId.trim())
  }

  addFeishuPairedUser(openId: string): void {
    const normalized = openId.trim()
    if (!normalized) {
      return
    }

    this.updateFeishuConfig((config) => ({
      ...config,
      pairedUserOpenIds: Array.from(new Set([...config.pairedUserOpenIds, normalized])).sort(
        (left, right) => left.localeCompare(right)
      )
    }))
  }

  removeFeishuPairedUser(openId: string): void {
    const normalized = openId.trim()
    if (!normalized) {
      return
    }

    this.updateFeishuConfig((config) => ({
      ...config,
      pairedUserOpenIds: config.pairedUserOpenIds.filter((entry) => entry !== normalized)
    }))
  }

  getQQBotPairedUserIds(): string[] {
    return this.getQQBotConfig().pairedUserIds
  }

  getQQBotPairedGroupIds(): string[] {
    return this.getQQBotConfig().pairedGroupIds
  }

  isQQBotPairedUser(userId: string | null | undefined): boolean {
    if (!userId) {
      return false
    }

    return this.getQQBotPairedUserIds().includes(userId.trim())
  }

  isQQBotPairedGroup(groupId: string | null | undefined): boolean {
    if (!groupId) {
      return false
    }

    return this.getQQBotPairedGroupIds().includes(groupId.trim())
  }

  addQQBotPairedUser(userId: string): void {
    const normalized = userId.trim()
    if (!normalized) {
      return
    }

    this.updateQQBotConfig((config) => ({
      ...config,
      pairedUserIds: Array.from(new Set([...config.pairedUserIds, normalized])).sort((a, b) =>
        a.localeCompare(b)
      )
    }))
  }

  removeQQBotPairedUser(userId: string): void {
    const normalized = userId.trim()
    if (!normalized) {
      return
    }

    this.updateQQBotConfig((config) => ({
      ...config,
      pairedUserIds: config.pairedUserIds.filter((entry) => entry !== normalized)
    }))
  }

  addQQBotPairedGroup(groupId: string): void {
    const normalized = groupId.trim()
    if (!normalized) {
      return
    }

    this.updateQQBotConfig((config) => ({
      ...config,
      pairedGroupIds: Array.from(new Set([...config.pairedGroupIds, normalized])).sort((a, b) =>
        a.localeCompare(b)
      )
    }))
  }

  getDiscordPairedChannelIds(): string[] {
    return this.getDiscordConfig().pairedChannelIds
  }

  isDiscordPairedChannel(channelId: string | null | undefined): boolean {
    if (!channelId) {
      return false
    }

    return this.getDiscordPairedChannelIds().includes(channelId.trim())
  }

  addDiscordPairedChannel(channelId: string): void {
    const normalized = channelId.trim()
    if (!normalized) {
      return
    }

    this.updateDiscordConfig((config) => ({
      ...config,
      pairedChannelIds: Array.from(new Set([...config.pairedChannelIds, normalized])).sort((a, b) =>
        a.localeCompare(b)
      )
    }))
  }

  removeDiscordPairedChannel(channelId: string): void {
    const normalized = channelId.trim()
    if (!normalized) {
      return
    }

    this.updateDiscordConfig((config) => ({
      ...config,
      pairedChannelIds: config.pairedChannelIds.filter((entry) => entry !== normalized)
    }))
  }

  getTelegramPairingState(): TelegramPairingState {
    return this.getTelegramConfig().pairing
  }

  getPairingState(): TelegramPairingState {
    return this.getTelegramPairingState()
  }

  getFeishuPairingState(): FeishuPairingState {
    return this.getFeishuConfig().pairing
  }

  getQQBotPairingState(): QQBotPairingState {
    return this.getQQBotConfig().pairing
  }

  getDiscordPairingState(): DiscordPairingState {
    return this.getDiscordConfig().pairing
  }

  getTelegramPairingSnapshot() {
    return buildTelegramPairingSnapshot(this.getTelegramConfig())
  }

  getFeishuPairingSnapshot() {
    return buildFeishuPairingSnapshot(this.getFeishuConfig())
  }

  getQQBotPairingSnapshot() {
    return buildQQBotPairingSnapshot(this.getQQBotConfig())
  }

  getDiscordPairingSnapshot() {
    return buildDiscordPairingSnapshot(this.getDiscordConfig())
  }

  createPairCode(channel: PairableRemoteChannel = 'telegram'): { code: string; expiresAt: number } {
    const pairing = createPairCode()
    this.updatePairing(channel, () => pairing)
    return {
      code: pairing.code!,
      expiresAt: pairing.expiresAt!
    }
  }

  clearPairCode(channel: PairableRemoteChannel = 'telegram'): void {
    this.updatePairing(channel, () => ({ code: null, expiresAt: null, failedAttempts: 0 }))
  }

  recordPairCodeFailure(
    channel: PairableRemoteChannel,
    maxAttempts: number
  ): { attempts: number; exhausted: boolean } {
    let result = {
      attempts: 0,
      exhausted: false
    }

    this.updatePairing(channel, (pairing) => {
      const attempts = pairing.failedAttempts + 1
      const exhausted = attempts >= maxAttempts
      result = { attempts, exhausted }
      return exhausted
        ? { code: null, expiresAt: null, failedAttempts: 0 }
        : { ...pairing, failedAttempts: attempts }
    })
    return result
  }

  private updatePairing(
    channel: PairableRemoteChannel,
    updater: (pairing: TelegramPairingState) => TelegramPairingState
  ): void {
    const key =
      channel === 'telegram' || channel === 'feishu' || channel === 'qqbot' ? channel : 'discord'
    this.updateChannelConfig(key, (config) => ({ ...config, pairing: updater(config.pairing) }))
  }

  rememberActiveEvent(endpointKey: string, eventId: string): void {
    this.activeEvents.set(endpointKey, eventId)
  }

  getActiveEvent(endpointKey: string): string | null {
    return this.activeEvents.get(endpointKey) ?? null
  }

  clearActiveEvent(endpointKey: string): void {
    this.activeEvents.delete(endpointKey)
  }

  rememberRemoteDeliveryState(endpointKey: string, state: RemoteDeliveryState): void {
    this.remoteDeliveryStates.set(endpointKey, copyDeliveryState(state))
  }

  getRemoteDeliveryState(endpointKey: string): RemoteDeliveryState | null {
    const state = this.remoteDeliveryStates.get(endpointKey)
    return state ? copyDeliveryState(state) : null
  }

  clearRemoteDeliveryState(endpointKey: string): void {
    this.remoteDeliveryStates.delete(endpointKey)
  }

  rememberSessionSnapshot(endpointKey: string, sessionIds: string[]): void {
    this.sessionSnapshots.set(endpointKey, [...sessionIds])
  }

  getSessionSnapshot(endpointKey: string): string[] {
    return this.sessionSnapshots.get(endpointKey) ?? []
  }

  createModelMenuState(
    endpointKey: string,
    sessionId: string,
    providers: TelegramModelMenuState['providers']
  ): string {
    return this.modelMenuStates.create(endpointKey, () => ({
      endpointKey,
      sessionId,
      createdAt: Date.now(),
      providers: providers.map((provider) => ({
        ...provider,
        models: provider.models.map((model) => ({ ...model }))
      }))
    }))
  }

  getModelMenuState(token: string, ttlMs: number): TelegramModelMenuState | null {
    const state = this.modelMenuStates.get(token, ttlMs)
    if (!state) return null

    return {
      ...state,
      providers: state.providers.map((provider) => ({
        ...provider,
        models: provider.models.map((model) => ({ ...model }))
      }))
    }
  }

  clearModelMenuState(token: string): void {
    this.modelMenuStates.delete(token)
  }

  createAgentMenuState(
    endpointKey: string,
    sessionId: string,
    agents: TelegramAgentOption[]
  ): string {
    return this.agentMenuStates.create(endpointKey, () => ({
      endpointKey,
      sessionId,
      createdAt: Date.now(),
      agents: agents.map((agent) => ({ ...agent }))
    }))
  }

  getAgentMenuState(token: string, ttlMs: number): TelegramAgentMenuState | null {
    const state = this.agentMenuStates.get(token, ttlMs)
    if (!state) return null

    return {
      ...state,
      agents: state.agents.map((agent) => ({ ...agent }))
    }
  }

  clearAgentMenuState(token: string): void {
    this.agentMenuStates.delete(token)
  }

  setChannelDefaultAgentId(endpointKey: string, agentId: string): void {
    const channel = this.resolveChannelFromEndpointKey(endpointKey)
    if (!channel) {
      return
    }

    const key = channel === 'weixin-ilink' ? 'weixinIlink' : channel
    this.updateChannelConfig(key, (config) => ({ ...config, defaultAgentId: agentId }))
  }

  createPendingInteractionState(
    endpointKey: string,
    interaction: RemotePendingInteraction
  ): string {
    return this.pendingInteractionStates.create(endpointKey, () => ({
      endpointKey,
      createdAt: Date.now(),
      messageId: interaction.messageId,
      toolCallId: interaction.toolCallId,
      permissionCode:
        interaction.type === 'permission' ? permissionReplyCode(interaction) : undefined
    }))
  }

  getPendingInteractionState(token: string, ttlMs: number = TELEGRAM_INTERACTION_CALLBACK_TTL_MS) {
    const state = this.pendingInteractionStates.get(token, ttlMs)
    return state ? { ...state } : null
  }

  clearPendingInteractionState(token: string): void {
    this.pendingInteractionStates.delete(token)
  }

  private getChannelBindings(channel: RemoteChannel): Record<string, RemoteEndpointBinding> {
    if (channel === 'weixin-ilink') {
      return this.getWeixinIlinkAccounts().reduce<Record<string, RemoteEndpointBinding>>(
        (bindings, account) => ({
          ...bindings,
          ...account.bindings
        }),
        {}
      )
    }

    const key =
      channel === 'telegram' || channel === 'feishu' || channel === 'qqbot' ? channel : 'discord'
    return this.getChannelConfig(key).bindings
  }

  private updateBindings(
    channel: PairableRemoteChannel,
    updater: (
      bindings: Record<string, RemoteEndpointBinding>
    ) => Record<string, RemoteEndpointBinding>
  ): void {
    this.updateChannelConfig(channel, (config) => ({
      ...config,
      bindings: updater(config.bindings)
    }))
  }

  private resolveChannelFromEndpointKey(endpointKey: string): RemoteChannel | null {
    return remoteChannels.find((channel) => endpointKey.startsWith(`${channel}:`)) ?? null
  }

  private getWeixinIlinkBindingsForAccount(
    accountId: string
  ): Record<string, RemoteEndpointBinding> {
    return this.getWeixinIlinkAccount(accountId)?.bindings ?? {}
  }

  private clearTransientStateForEndpoint(endpointKey: string): void {
    this.activeEvents.delete(endpointKey)
    this.sessionSnapshots.delete(endpointKey)
    this.modelMenuStates.clearEndpoint(endpointKey)
    this.agentMenuStates.clearEndpoint(endpointKey)
    this.pendingInteractionStates.clearEndpoint(endpointKey)
    this.clearRemoteDeliveryState(endpointKey)
  }
}

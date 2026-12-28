import { Clipboard, effect, openUrl, signal, Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import type {
  DiscordPairingSnapshot,
  FeishuBrand,
  FeishuPairingSnapshot,
  PairableRemoteChannel,
  QQBotPairingSnapshot,
  RemoteBindingSummary,
  RemoteChannel,
  RemoteChannelStatus,
  RemotePairingSnapshot,
  RemoteRuntimeState,
  TelegramPairingSnapshot,
  WeixinIlinkAccountStatus,
  WeixinIlinkAccountSummary,
  WeixinIlinkRemoteStatus
} from '@shared/types/remote'
import {
  coreStatus,
  createConfigClient,
  createRemoteControlClient,
  showNativeOpenDialog
} from '../../../api'
import {
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  InlineError,
  Input,
  pushToast,
  Select,
  Spinner,
  StatusPill,
  Switch,
  tr
} from '../../../ui'
import {
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

const CHANNELS: Array<{
  id: RemoteChannel
  labelKey: string
  descriptionKey: string
  pairable: boolean
  pairInstructionKey?: string
}> = [
  {
    id: 'telegram',
    labelKey: 'settings.remote.telegram.title',
    descriptionKey: 'settings.remote.telegram.description',
    pairable: true,
    pairInstructionKey: 'settings.remote.remoteControl.pairDialogInstructionTelegram'
  },
  {
    id: 'feishu',
    labelKey: 'settings.remote.feishu.title',
    descriptionKey: 'settings.remote.feishu.description',
    pairable: true,
    pairInstructionKey: 'settings.remote.remoteControl.pairDialogInstructionFeishu'
  },
  {
    id: 'qqbot',
    labelKey: 'settings.remote.qqbot.title',
    descriptionKey: 'settings.remote.qqbot.description',
    pairable: true,
    pairInstructionKey: 'settings.remote.remoteControl.pairDialogInstructionQQBot'
  },
  {
    id: 'discord',
    labelKey: 'settings.remote.discord.title',
    descriptionKey: 'settings.remote.discord.description',
    pairable: true,
    pairInstructionKey: 'settings.remote.remoteControl.pairDialogInstructionDiscord'
  },
  {
    id: 'weixin-ilink',
    labelKey: 'settings.remote.weixinIlink.title',
    descriptionKey: 'settings.remote.weixinIlink.description',
    pairable: false
  }
]

interface ChannelDraft {
  remoteEnabled: boolean
  defaultAgentId: string
  defaultWorkdir: string
  botToken: string
  brand: FeishuBrand
  appId: string
  appSecret: string
  verificationToken: string
  encryptKey: string
  enableStreamingCards: boolean
  pairedUserOpenIds: string[]
  pairedUserIds: string[]
  pairedChannelIds: string[]
  accounts: WeixinIlinkAccountSummary[]
}

interface ChannelState {
  loaded: boolean
  loading: boolean
  loadError: string | null
  saving: boolean
  dirty: boolean
  draftRevision: number
  rawPersisted: Record<string, unknown> | null
  draft: ChannelDraft
  status: RemoteChannelStatus | null
  bindings: RemoteBindingSummary[]
  pairingSnapshot: RemotePairingSnapshot | null
  pairCode: string | null
  pairCodeExpiresAt: number | null
}

interface AuthorizedPrincipalRow {
  id: string
  label: string
  kind?: string
}

type FeishuAuthPhase = 'idle' | 'starting' | 'waiting' | 'authorized' | 'failed' | 'cancelled'
type WeixinLoginPhase = 'idle' | 'starting' | 'waiting' | 'connected' | 'failed'

function createEmptyDraft(): ChannelDraft {
  return {
    remoteEnabled: false,
    defaultAgentId: 'deepchat',
    defaultWorkdir: '',
    botToken: '',
    brand: 'feishu',
    appId: '',
    appSecret: '',
    verificationToken: '',
    encryptKey: '',
    enableStreamingCards: true,
    pairedUserOpenIds: [],
    pairedUserIds: [],
    pairedChannelIds: [],
    accounts: []
  }
}

function createInitialChannelState(): ChannelState {
  return {
    loaded: false,
    loading: false,
    loadError: null,
    saving: false,
    dirty: false,
    draftRevision: 0,
    rawPersisted: null,
    draft: createEmptyDraft(),
    status: null,
    bindings: [],
    pairingSnapshot: null,
    pairCode: null,
    pairCodeExpiresAt: null
  }
}

function createInitialStateMap(): Record<RemoteChannel, ChannelState> {
  return {
    telegram: createInitialChannelState(),
    feishu: createInitialChannelState(),
    qqbot: createInitialChannelState(),
    discord: createInitialChannelState(),
    'weixin-ilink': createInitialChannelState()
  }
}

function parseDraftFromSettings(
  ch: RemoteChannel,
  settings: Record<string, unknown> | null
): ChannelDraft {
  const rec = settings ?? {}
  const base = createEmptyDraft()
  return {
    ...base,
    remoteEnabled: Boolean(rec.remoteEnabled ?? rec.enabled),
    defaultAgentId:
      typeof rec.defaultAgentId === 'string' && rec.defaultAgentId.trim()
        ? rec.defaultAgentId.trim()
        : 'deepchat',
    defaultWorkdir: typeof rec.defaultWorkdir === 'string' ? rec.defaultWorkdir : '',
    botToken:
      (ch === 'telegram' || ch === 'discord') && typeof rec.botToken === 'string'
        ? rec.botToken
        : '',
    brand: ch === 'feishu' && rec.brand === 'lark' ? 'lark' : 'feishu',
    appId: (ch === 'feishu' || ch === 'qqbot') && typeof rec.appId === 'string' ? rec.appId : '',
    appSecret:
      ch === 'feishu' && typeof rec.appSecret === 'string'
        ? rec.appSecret
        : ch === 'qqbot' && typeof rec.clientSecret === 'string'
          ? rec.clientSecret
          : '',
    verificationToken:
      ch === 'feishu' && typeof rec.verificationToken === 'string' ? rec.verificationToken : '',
    encryptKey: ch === 'feishu' && typeof rec.encryptKey === 'string' ? rec.encryptKey : '',
    enableStreamingCards:
      ch === 'feishu' && typeof rec.enableStreamingCards === 'boolean'
        ? rec.enableStreamingCards
        : true,
    pairedUserOpenIds:
      ch === 'feishu' && Array.isArray(rec.pairedUserOpenIds)
        ? rec.pairedUserOpenIds.filter((v): v is string => typeof v === 'string')
        : [],
    pairedUserIds:
      ch === 'qqbot' && Array.isArray(rec.pairedUserIds)
        ? rec.pairedUserIds.filter((v): v is string => typeof v === 'string')
        : [],
    pairedChannelIds:
      ch === 'discord' && Array.isArray(rec.pairedChannelIds)
        ? rec.pairedChannelIds.filter((v): v is string => typeof v === 'string')
        : [],
    accounts:
      ch === 'weixin-ilink' && Array.isArray(rec.accounts)
        ? (rec.accounts as WeixinIlinkAccountSummary[]).map((a) => ({ ...a }))
        : []
  }
}

function buildPayloadForChannel(
  ch: RemoteChannel,
  draft: ChannelDraft,
  rawPersisted: Record<string, unknown> | null
): Record<string, unknown> {
  const persisted = rawPersisted ? { ...rawPersisted } : {}
  const defaultAgentId = draft.defaultAgentId.trim() || 'deepchat'
  const defaultWorkdir = draft.defaultWorkdir.trim()

  if (ch === 'telegram') {
    return {
      ...persisted,
      botToken: draft.botToken.trim(),
      remoteEnabled: draft.remoteEnabled,
      defaultAgentId,
      defaultWorkdir
    }
  }
  if (ch === 'discord') {
    return {
      ...persisted,
      botToken: draft.botToken.trim(),
      remoteEnabled: draft.remoteEnabled,
      defaultAgentId,
      defaultWorkdir,
      pairedChannelIds: draft.pairedChannelIds
    }
  }
  if (ch === 'feishu') {
    return {
      ...persisted,
      brand: draft.brand,
      appId: draft.appId.trim(),
      appSecret: draft.appSecret.trim(),
      verificationToken: draft.verificationToken.trim(),
      encryptKey: draft.encryptKey.trim(),
      remoteEnabled: draft.remoteEnabled,
      enableStreamingCards: draft.enableStreamingCards,
      defaultAgentId,
      defaultWorkdir,
      pairedUserOpenIds: draft.pairedUserOpenIds
    }
  }
  if (ch === 'qqbot') {
    return {
      ...persisted,
      appId: draft.appId.trim(),
      clientSecret: draft.appSecret.trim(),
      remoteEnabled: draft.remoteEnabled,
      defaultAgentId,
      defaultWorkdir,
      pairedUserIds: draft.pairedUserIds
    }
  }
  return {
    ...persisted,
    remoteEnabled: draft.remoteEnabled,
    defaultAgentId,
    defaultWorkdir,
    accounts: draft.accounts.map((a) => ({ ...a }))
  }
}

function extractAuthorizedPrincipals(
  ch: RemoteChannel,
  snapshot: RemotePairingSnapshot | null
): AuthorizedPrincipalRow[] {
  if (!snapshot) return []
  if (ch === 'telegram') {
    const s = snapshot as TelegramPairingSnapshot
    return (s.allowedUserIds ?? []).map((id) => ({ id: String(id), label: String(id) }))
  }
  if (ch === 'feishu') {
    const s = snapshot as FeishuPairingSnapshot
    return (s.pairedUserOpenIds ?? []).map((id) => ({ id, label: id }))
  }
  if (ch === 'qqbot') {
    const s = snapshot as QQBotPairingSnapshot
    return [
      ...(s.pairedUserIds ?? []).map((id) => ({ id, label: id, kind: 'dm' })),
      ...(s.pairedGroupIds ?? []).map((id) => ({ id, label: id, kind: 'group' }))
    ]
  }
  if (ch === 'discord') {
    const s = snapshot as DiscordPairingSnapshot
    return (s.pairedChannelIds ?? []).map((id) => ({ id, label: id }))
  }
  return []
}

function resolveRemoteMessage(
  input: { message?: string | null; messageKey?: string | null },
  fallbackKey: string
): string {
  if (input.messageKey?.trim()) {
    return tr(input.messageKey.trim())
  }
  if (input.message?.trim()) {
    return input.message.trim()
  }
  return tr(fallbackKey)
}

function formatEndpointDisplay(binding: RemoteBindingSummary): string {
  const thread = binding.threadId ? `:${binding.threadId}` : ''
  return `${binding.channel}:${binding.chatId}${thread}`
}

function isPairableChannel(ch: RemoteChannel): ch is PairableRemoteChannel {
  return ch === 'telegram' || ch === 'feishu' || ch === 'qqbot' || ch === 'discord'
}

function runtimeStateLabel(state: RemoteRuntimeState): string {
  switch (state) {
    case 'disabled':
      return tr('settings.remote.status.states.disabled')
    case 'starting':
      return tr('settings.remote.status.states.starting')
    case 'running':
      return tr('settings.remote.status.states.running')
    case 'backoff':
      return tr('settings.remote.status.states.backoff')
    case 'error':
      return tr('settings.remote.status.states.error')
    default:
      return tr('settings.remote.status.states.stopped')
  }
}

function bindingKindLabel(kind: string): string {
  if (kind === 'dm') return tr('settings.remote.bindingKinds.dm')
  if (kind === 'topic') return tr('settings.remote.bindingKinds.topic')
  return tr('settings.remote.bindingKinds.group')
}

function formatChannelOverview(ch: RemoteChannel, state: ChannelState): string {
  const st = state.status
  const bindingCount = st?.bindingCount ?? state.bindings.length
  if (ch === 'telegram') {
    const pairedCount =
      st && st.channel === 'telegram'
        ? st.allowedUserCount
        : extractAuthorizedPrincipals(ch, state.pairingSnapshot).length
    return tr('settings.remote.overview.telegram', { bindingCount, pairedCount })
  }
  if (ch === 'feishu') {
    const pairedCount =
      st && st.channel === 'feishu'
        ? st.pairedUserCount
        : extractAuthorizedPrincipals(ch, state.pairingSnapshot).length
    return tr('settings.remote.overview.feishu', { bindingCount, pairedCount })
  }
  if (ch === 'qqbot') {
    const pairedCount =
      st && st.channel === 'qqbot'
        ? st.pairedUserCount
        : extractAuthorizedPrincipals(ch, state.pairingSnapshot).length
    return tr('settings.remote.overview.qqbot', { bindingCount, pairedCount })
  }
  if (ch === 'discord') {
    const pairedCount =
      st && st.channel === 'discord'
        ? st.pairedChannelCount
        : extractAuthorizedPrincipals(ch, state.pairingSnapshot).length
    return tr('settings.remote.overview.discord', { bindingCount, pairedCount })
  }
  const wxSt = st && st.channel === 'weixin-ilink' ? st : null
  const accountCount = wxSt ? wxSt.accountCount : state.draft.accounts.length
  const connectedCount = wxSt ? wxSt.connectedAccountCount : 0
  return tr('settings.remote.overview.weixinIlink', {
    bindingCount,
    accountCount,
    connectedCount
  })
}

type RemoteAgentItem = Awaited<
  ReturnType<ReturnType<typeof createConfigClient>['listAgents']>
>[number]

export function RemoteControlPage() {
  const activeChannel = signal<RemoteChannel>('telegram')
  const channelStates = signal<Record<RemoteChannel, ChannelState>>(createInitialStateMap())
  const availableAgents = signal<RemoteAgentItem[]>([])
  const agentsLoaded = signal(false)

  // Per-channel monotonic load sequence to discard stale responses (K04)
  const loadSeq: Record<RemoteChannel, number> = {
    telegram: 0,
    feishu: 0,
    qqbot: 0,
    discord: 0,
    'weixin-ilink': 0
  }

  // Binding / principal revocation confirmations (K03)
  const revokeBindingTarget = signal<{
    channel: RemoteChannel
    binding: RemoteBindingSummary
  } | null>(null)
  const revokingBinding = signal(false)

  const revokePrincipalTarget = signal<{
    channel: PairableRemoteChannel
    principal: AuthorizedPrincipalRow
  } | null>(null)
  const revokingPrincipal = signal(false)

  // Pair code busy state
  const pairCodeBusy = signal(false)

  // Feishu / Lark OAuth full lifecycle state (K02)
  const feishuAuthPhase = signal<FeishuAuthPhase>('idle')
  const feishuAuthTargetBrand = signal<FeishuBrand>('feishu')
  const feishuAuthSessionKey = signal<string | null>(null)
  const feishuAuthUrl = signal<string | null>(null)
  const feishuAuthRedirectUri = signal<string | null>(null)
  const feishuAuthMessage = signal('')
  const feishuAuthError = signal<string | null>(null)
  const feishuAuthOpenId = signal<string | null>(null)
  let feishuAuthSeq = 0

  // Weixin iLink login full lifecycle & account management state (K01)
  const wxDialogOpen = signal(false)
  const wxPhase = signal<WeixinLoginPhase>('idle')
  const wxLoginUrl = signal<string | null>(null)
  const wxMessage = signal('')
  const wxError = signal<string | null>(null)
  const wxAccountActionId = signal<string | null>(null)
  const removeWxAccountTarget = signal<WeixinIlinkAccountSummary | null>(null)
  const removingWxAccount = signal(false)
  let wxLoginSeq = 0

  const updateChannelState = (ch: RemoteChannel, updater: (prev: ChannelState) => ChannelState) => {
    channelStates.update((map) => ({
      ...map,
      [ch]: updater(map[ch])
    }))
  }

  const updateChannelDraft = (ch: RemoteChannel, updater: (prev: ChannelDraft) => ChannelDraft) => {
    updateChannelState(ch, (prev) => {
      if (!prev.loaded) return prev
      return {
        ...prev,
        draft: updater(prev.draft),
        dirty: true,
        draftRevision: prev.draftRevision + 1
      }
    })
  }

  const loadAgents = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const list = await createConfigClient().listAgents()
      availableAgents.set(list.filter((a) => a.enabled))
      agentsLoaded.set(true)
    } catch {
      // keep existing agent list if query fails
    }
  }

  const loadChannel = async (ch: RemoteChannel, options: { preserveDirtyDraft?: boolean } = {}) => {
    if (coreStatus().state !== 'ready') return
    const seq = ++loadSeq[ch]
    const revisionAtStart = channelStates()[ch].draftRevision

    updateChannelState(ch, (prev) => ({
      ...prev,
      loading: true,
      loadError: null
    }))

    try {
      const client = createRemoteControlClient()
      const [settings, status, bindings, pairingSnapshot] = await Promise.all([
        client.getChannelSettings(ch),
        ch === 'weixin-ilink'
          ? client.getWeixinIlinkStatus().catch(() => client.getChannelStatus(ch))
          : client.getChannelStatus(ch).catch(() => null),
        client.getChannelBindings(ch).catch(() => [] as RemoteBindingSummary[]),
        isPairableChannel(ch)
          ? client.getChannelPairingSnapshot(ch).catch(() => null)
          : Promise.resolve(null)
      ])

      if (seq !== loadSeq[ch]) return

      const rec = (settings ?? {}) as unknown as Record<string, unknown>
      const parsedDraft = parseDraftFromSettings(ch, rec)

      updateChannelState(ch, (prev) => {
        // K04: never clobber user edits made while load was in flight
        const keepDraft =
          prev.draftRevision !== revisionAtStart ||
          (Boolean(options.preserveDirtyDraft) && prev.dirty)
        return {
          ...prev,
          loaded: true,
          loading: false,
          loadError: null,
          rawPersisted: rec,
          draft: keepDraft ? prev.draft : parsedDraft,
          dirty: keepDraft ? prev.dirty : false,
          status,
          bindings: Array.isArray(bindings) ? bindings : [],
          pairingSnapshot,
          pairCode: pairingSnapshot ? pairingSnapshot.pairCode : prev.pairCode,
          pairCodeExpiresAt: pairingSnapshot
            ? pairingSnapshot.pairCodeExpiresAt
            : prev.pairCodeExpiresAt
        }
      })
    } catch (error) {
      if (seq !== loadSeq[ch]) return
      const msg = error instanceof Error ? error.message : String(error)
      updateChannelState(ch, (prev) => ({
        ...prev,
        loading: false,
        loadError: msg
      }))
    }
  }

  effect(() => {
    const ready = coreStatus().state === 'ready'
    const ch = activeChannel()
    if (!ready) return
    queueMicrotask(() => {
      if (!agentsLoaded()) {
        void loadAgents()
      }
      void loadChannel(ch, { preserveDirtyDraft: true })
    })
  })

  // Poll only the visible runtime. Never reload a settings draft in the background.
  effect(() => {
    const ch = activeChannel()
    if (coreStatus().state !== 'ready') return
    let disposed = false
    let busy = false
    const refreshStatus = async () => {
      const state = channelStates()[ch]
      if (
        busy ||
        !state.loaded ||
        state.saving ||
        state.loading ||
        pairCodeBusy() ||
        (!state.status?.enabled && !state.pairCode)
      )
        return
      busy = true
      const seq = loadSeq[ch]
      try {
        const client = createRemoteControlClient()
        const [status, bindings, snapshot] = await Promise.all([
          client.getChannelStatus(ch),
          client.getChannelBindings(ch),
          isPairableChannel(ch) ? client.getChannelPairingSnapshot(ch) : Promise.resolve(null)
        ])
        if (
          disposed ||
          seq !== loadSeq[ch] ||
          pairCodeBusy() ||
          state.pairCode !== channelStates()[ch].pairCode
        )
          return
        updateChannelState(ch, (prev) => ({
          ...prev,
          status,
          bindings,
          pairingSnapshot: snapshot,
          pairCode: snapshot?.pairCode ?? null,
          pairCodeExpiresAt: snapshot?.pairCodeExpiresAt ?? null
        }))
      } catch {
        // Keep the last successful snapshot during a transient disconnect.
      } finally {
        busy = false
      }
    }
    const timer = setInterval(() => void refreshStatus(), 3000)
    return () => {
      disposed = true
      clearInterval(timer)
    }
  })

  const saveChannel = async (
    ch: RemoteChannel,
    options: { silent?: boolean } = {}
  ): Promise<boolean> => {
    if (coreStatus().state !== 'ready') {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: 'Core runtime is not ready.',
        tone: 'error'
      })
      return false
    }

    // K04: Snapshot ONLY the requested channel's loaded draft; refuse to save unloaded channel
    const snap = channelStates()[ch]
    if (!snap.loaded || snap.loading) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: tr('common.loading'),
        tone: 'error'
      })
      return false
    }

    const draftSnapshot: ChannelDraft = {
      ...snap.draft,
      pairedUserOpenIds: [...snap.draft.pairedUserOpenIds],
      pairedUserIds: [...snap.draft.pairedUserIds],
      pairedChannelIds: [...snap.draft.pairedChannelIds],
      accounts: snap.draft.accounts.map((a) => ({ ...a }))
    }
    const persistedSnapshot = snap.rawPersisted ? { ...snap.rawPersisted } : null
    const revisionAtSave = snap.draftRevision

    loadSeq[ch] += 1
    updateChannelState(ch, (prev) => ({ ...prev, saving: true }))
    try {
      const payload = buildPayloadForChannel(ch, draftSnapshot, persistedSnapshot)
      const saved = await createRemoteControlClient().saveChannelSettings(ch, payload as never)
      const savedRec = (saved ?? payload) as unknown as Record<string, unknown>
      const savedDraft = parseDraftFromSettings(ch, savedRec)

      updateChannelState(ch, (prev) => {
        const editedDuringSave = prev.draftRevision !== revisionAtSave
        return {
          ...prev,
          saving: false,
          loaded: true,
          rawPersisted: savedRec,
          draft: editedDuringSave ? prev.draft : savedDraft,
          dirty: editedDuringSave ? true : false
        }
      })

      if (!options.silent) {
        pushToast({ title: tr('common.save'), tone: 'success', durationMs: 1800 })
      }
      await loadChannel(ch, { preserveDirtyDraft: true })
      return true
    } catch (error) {
      updateChannelState(ch, (prev) => ({ ...prev, saving: false }))
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
      return false
    }
  }

  // K03: Revoke individual binding
  const confirmRevokeBinding = async () => {
    const target = revokeBindingTarget()
    if (!target || revokingBinding()) return
    if (coreStatus().state !== 'ready') return
    revokingBinding.set(true)
    try {
      await createRemoteControlClient().removeChannelBinding(
        target.channel,
        target.binding.endpointKey
      )
      updateChannelState(target.channel, (prev) => ({
        ...prev,
        bindings: prev.bindings.filter((b) => b.endpointKey !== target.binding.endpointKey)
      }))
      revokeBindingTarget.set(null)
      pushToast({
        title: tr('common.delete'),
        description: formatEndpointDisplay(target.binding),
        tone: 'success',
        durationMs: 2000
      })
      await loadChannel(target.channel, { preserveDirtyDraft: true })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      revokingBinding.set(false)
    }
  }

  // K03: Revoke individual authorized principal
  const confirmRevokePrincipal = async () => {
    const target = revokePrincipalTarget()
    if (!target || revokingPrincipal()) return
    if (coreStatus().state !== 'ready') return
    revokingPrincipal.set(true)
    try {
      await createRemoteControlClient().removeChannelPrincipal(target.channel, target.principal.id)
      revokePrincipalTarget.set(null)
      pushToast({
        title: tr('common.delete'),
        description: target.principal.label,
        tone: 'success',
        durationMs: 2000
      })
      await loadChannel(target.channel, { preserveDirtyDraft: true })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      revokingPrincipal.set(false)
    }
  }

  // Pair code generation & clearing
  const createPairCodeForActive = async () => {
    const ch = activeChannel()
    if (!isPairableChannel(ch) || coreStatus().state !== 'ready' || pairCodeBusy()) return
    pairCodeBusy.set(true)
    try {
      const res = await createRemoteControlClient().createChannelPairCode(ch)
      updateChannelState(ch, (prev) => ({
        ...prev,
        pairCode: res.code ?? null,
        pairCodeExpiresAt: res.expiresAt ?? null
      }))
      pushToast({
        title: `${tr('settings.remote.remoteControl.pairCode')}: ${res.code ?? ''}`,
        tone: 'info',
        durationMs: 4000
      })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      pairCodeBusy.set(false)
    }
  }

  const clearPairCodeForActive = async () => {
    const ch = activeChannel()
    if (!isPairableChannel(ch) || coreStatus().state !== 'ready' || pairCodeBusy()) return
    pairCodeBusy.set(true)
    try {
      await createRemoteControlClient().clearChannelPairCode(ch)
      updateChannelState(ch, (prev) => ({
        ...prev,
        pairCode: null,
        pairCodeExpiresAt: null
      }))
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      pairCodeBusy.set(false)
    }
  }

  // K02: Feishu / Lark OAuth full start -> wait -> complete/cancel/timeout lifecycle
  const startFeishuOAuth = async () => {
    if (coreStatus().state !== 'ready') return
    const currentPhase = feishuAuthPhase()
    if (currentPhase === 'starting' || currentPhase === 'waiting') return

    const feishuState = channelStates().feishu
    if (feishuState.loaded && feishuState.dirty) {
      const persisted = await saveChannel('feishu', { silent: true })
      if (!persisted) return
    }

    const draft = channelStates().feishu.draft
    const seq = ++feishuAuthSeq
    feishuAuthTargetBrand.set(draft.brand)
    feishuAuthPhase.set('starting')
    feishuAuthSessionKey.set(null)
    feishuAuthUrl.set(null)
    feishuAuthRedirectUri.set(null)
    feishuAuthMessage.set(tr('common.loading'))
    feishuAuthError.set(null)
    feishuAuthOpenId.set(null)

    let startedSessionKey: string | null = null
    try {
      const client = createRemoteControlClient()
      const session = await client.startFeishuAuth({
        brand: draft.brand,
        appId: draft.appId.trim() || undefined,
        appSecret: draft.appSecret.trim() || undefined
      })
      startedSessionKey = session.sessionKey

      if (seq !== feishuAuthSeq) {
        await client.cancelFeishuAuth(session.sessionKey).catch(() => undefined)
        return
      }

      feishuAuthSessionKey.set(session.sessionKey)
      feishuAuthUrl.set(session.authUrl ?? null)
      feishuAuthRedirectUri.set(session.redirectUri ?? null)
      feishuAuthPhase.set('waiting')
      feishuAuthMessage.set(resolveRemoteMessage(session, 'settings.remote.feishu.authStarted'))

      const result = await client.waitForFeishuAuth({
        sessionKey: session.sessionKey,
        timeoutMs: 5 * 60_000
      })

      if (seq !== feishuAuthSeq) return

      feishuAuthSessionKey.set(null)
      if (result.authorized) {
        feishuAuthPhase.set('authorized')
        feishuAuthOpenId.set(result.openId ?? null)
        feishuAuthError.set(null)
        const successDesc = result.openId
          ? tr('settings.remote.feishu.authSuccessDescription', { openId: result.openId })
          : resolveRemoteMessage(result, 'settings.remote.feishu.authSuccess')
        feishuAuthMessage.set(successDesc)
        pushToast({
          title: tr('settings.remote.feishu.authSuccessTitle'),
          description: successDesc,
          tone: 'success'
        })
        await loadChannel('feishu', { preserveDirtyDraft: false })
      } else {
        const isCancelled = result.messageKey === 'settings.remote.feishu.authCancelled'
        feishuAuthPhase.set(isCancelled ? 'cancelled' : 'failed')
        feishuAuthMessage.set('')
        feishuAuthError.set(resolveRemoteMessage(result, 'settings.remote.feishu.authFailed'))
      }
    } catch (error) {
      if (seq !== feishuAuthSeq) return
      if (startedSessionKey) {
        await createRemoteControlClient()
          .cancelFeishuAuth(startedSessionKey)
          .catch(() => undefined)
      }
      feishuAuthSessionKey.set(null)
      feishuAuthPhase.set('failed')
      feishuAuthMessage.set('')
      feishuAuthError.set(
        error instanceof Error && error.message.trim()
          ? error.message
          : tr('settings.remote.feishu.authFailed')
      )
    }
  }

  const cancelFeishuOAuth = async () => {
    feishuAuthSeq += 1
    const key = feishuAuthSessionKey()
    feishuAuthSessionKey.set(null)
    feishuAuthPhase.set('cancelled')
    feishuAuthMessage.set(tr('settings.remote.feishu.authCancelled'))
    feishuAuthError.set(null)
    if (key && coreStatus().state === 'ready') {
      await createRemoteControlClient()
        .cancelFeishuAuth(key)
        .catch(() => undefined)
    }
  }

  // K01: Weixin iLink login full start -> wait -> complete/cancel/refresh lifecycle
  const closeWeixinLoginDialog = () => {
    wxLoginSeq += 1
    wxDialogOpen.set(false)
    wxPhase.set('idle')
    wxLoginUrl.set(null)
    wxMessage.set('')
    wxError.set(null)
  }

  const startWeixinLogin = async (force = false) => {
    if (coreStatus().state !== 'ready') return
    if (wxPhase() === 'starting') return

    const wxState = channelStates()['weixin-ilink']
    if (wxState.loaded && wxState.dirty) {
      const persisted = await saveChannel('weixin-ilink', { silent: true })
      if (!persisted) return
    }

    const seq = ++wxLoginSeq
    wxDialogOpen.set(true)
    wxPhase.set('starting')
    wxLoginUrl.set(null)
    wxMessage.set(tr('common.loading'))
    wxError.set(null)

    try {
      const client = createRemoteControlClient()
      const session = await client.startWeixinIlinkLogin({ force })
      if (seq !== wxLoginSeq) return

      wxLoginUrl.set(session.loginUrl ?? null)
      wxPhase.set('waiting')
      wxMessage.set(resolveRemoteMessage(session, 'settings.remote.weixinIlink.loginWindowOpened'))

      const result = await client.waitForWeixinIlinkLogin({
        sessionKey: session.sessionKey,
        timeoutMs: 8 * 60_000
      })
      if (seq !== wxLoginSeq) return

      if (result.connected) {
        wxPhase.set('connected')
        wxError.set(null)
        wxMessage.set(resolveRemoteMessage(result, 'settings.remote.weixinIlink.loginConnected'))
        await loadChannel('weixin-ilink', { preserveDirtyDraft: false })
        closeWeixinLoginDialog()
        pushToast({
          title: tr('settings.remote.weixinIlink.loginSuccessTitle'),
          description: result.account?.accountId
            ? tr('settings.remote.weixinIlink.loginSuccessDescription', {
                accountId: result.account.accountId
              })
            : tr('settings.remote.weixinIlink.loginConnected'),
          tone: 'success'
        })
      } else {
        wxPhase.set('failed')
        wxMessage.set('')
        wxError.set(resolveRemoteMessage(result, 'settings.remote.weixinIlink.loginFailed'))
      }
    } catch (error) {
      if (seq !== wxLoginSeq) return
      wxPhase.set('failed')
      wxMessage.set('')
      wxError.set(
        error instanceof Error && error.message.trim()
          ? error.message
          : tr('settings.remote.weixinIlink.loginFailed')
      )
    }
  }

  const toggleWeixinAccountEnabled = async (accountId: string, enabled: boolean) => {
    updateChannelDraft('weixin-ilink', (d) => ({
      ...d,
      accounts: d.accounts.map((a) => (a.accountId === accountId ? { ...a, enabled } : a))
    }))
    await saveChannel('weixin-ilink', { silent: true })
  }

  const restartWeixinAccount = async (accountId: string) => {
    if (coreStatus().state !== 'ready' || wxAccountActionId()) return
    wxAccountActionId.set(accountId)
    try {
      await createRemoteControlClient().restartWeixinIlinkAccount(accountId)
      pushToast({
        title: tr('settings.remote.weixinIlink.restartAccount'),
        description: accountId,
        tone: 'success',
        durationMs: 2000
      })
      await loadChannel('weixin-ilink', { preserveDirtyDraft: true })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      wxAccountActionId.set(null)
    }
  }

  const confirmRemoveWeixinAccount = async () => {
    const target = removeWxAccountTarget()
    if (!target || removingWxAccount() || coreStatus().state !== 'ready') return
    removingWxAccount.set(true)
    try {
      await createRemoteControlClient().removeWeixinIlinkAccount(target.accountId)
      removeWxAccountTarget.set(null)
      pushToast({
        title: tr('settings.remote.weixinIlink.removeAccount'),
        description: target.accountId,
        tone: 'success',
        durationMs: 2000
      })
      await loadChannel('weixin-ilink', { preserveDirtyDraft: false })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      removingWxAccount.set(false)
    }
  }

  const pickDefaultWorkdir = async () => {
    const ch = activeChannel()
    const current = channelStates()[ch].draft.defaultWorkdir
    const result = await showNativeOpenDialog({
      title: tr('settings.remote.remoteControl.defaultWorkdir'),
      defaultPath: current || undefined,
      properties: ['openDirectory', 'createDirectory']
    })
    if (!result.canceled && result.filePaths[0]) {
      updateChannelDraft(ch, (d) => ({ ...d, defaultWorkdir: result.filePaths[0] }))
    }
  }

  const currentMeta = () => CHANNELS.find((c) => c.id === activeChannel()) ?? CHANNELS[0]
  const currentState = () => channelStates()[activeChannel()]

  const agentSelectItems = () => {
    const agents = availableAgents()
    const currentId = currentState().draft.defaultAgentId
    const items = agents.map((a) => ({
      value: a.id,
      title: a.agentType === 'acp' ? `${a.name || a.id} (ACP)` : a.name || a.id
    }))
    if (currentId && !items.some((i) => i.value === currentId)) {
      items.unshift({
        value: currentId,
        title: `${currentId} (${tr('settings.cronJobs.status.invalidAgentShort')})`
      })
    }
    if (items.length === 0) {
      items.push({ value: 'deepchat', title: 'DeepChat' })
    }
    return items
  }

  const currentAgentLabel = () => {
    const id = currentState().draft.defaultAgentId
    const match = agentSelectItems().find((i) => i.value === id)
    return match?.title ?? id
  }

  const authorizedPrincipals = () =>
    extractAuthorizedPrincipals(activeChannel(), currentState().pairingSnapshot)

  const weixinStatus = (): WeixinIlinkRemoteStatus | null => {
    const st = channelStates()['weixin-ilink'].status
    return st && st.channel === 'weixin-ilink' ? st : null
  }

  const weixinAccounts = (): WeixinIlinkAccountStatus[] => {
    const st = weixinStatus()
    if (st && Array.isArray(st.accounts) && st.accounts.length > 0) {
      return st.accounts
    }
    return channelStates()['weixin-ilink'].draft.accounts.map((a) => ({
      ...a,
      state: a.enabled ? 'stopped' : 'disabled',
      connected: false,
      bindingCount: 0,
      lastError: null
    }))
  }

  const runtimeStateText = () => currentState().status?.state ?? 'stopped'
  const runtimeLastError = () => currentState().status?.lastError ?? null
  const isRuntimeConnected = () => runtimeStateText() === 'running'

  const feishuBrandLabel = (brand: FeishuBrand) =>
    brand === 'lark'
      ? tr('settings.remote.feishu.brandLark')
      : tr('settings.remote.feishu.brandFeishu')

  return (
    <SettingsPageShell
      title={tr('settings.remote.title')}
      description={tr('settings.remote.description')}
      action={
        <View class="flex-row items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label={tr('mcp.tools.refresh')}
            loading={currentState().loading}
            onPress={() => {
              void loadAgents()
              void loadChannel(activeChannel(), { preserveDirtyDraft: false })
            }}
          />
          <Button
            testID="remote-save-btn"
            variant="primary"
            size="sm"
            icon="save"
            label={tr('common.save')}
            loading={currentState().saving}
            disabled={!currentState().loaded || currentState().loading || currentState().saving}
            onPress={() => void saveChannel(activeChannel())}
          />
        </View>
      }
    >
      <View class="flex-row items-center gap-1.5 flex-wrap">
        <Each of={CHANNELS}>
          {(ch) => (
            <BaseButton
              testID={`remote-tab-${ch().id}`}
              onPress={() => activeChannel.set(ch().id)}
              class={
                activeChannel() === ch().id
                  ? 'px-3 py-1.5 rounded-md bg-primary'
                  : 'px-3 py-1.5 rounded-md border border-border bg-card hover:bg-accent'
              }
            >
              <View class="flex-row items-center gap-1.5">
                <Text
                  class={
                    activeChannel() === ch().id
                      ? 'text-xs font-medium text-primary-foreground'
                      : 'text-xs text-foreground'
                  }
                >
                  {tr(ch().labelKey)}
                </Text>
                <If when={channelStates()[ch().id].dirty}>
                  <Text
                    class={
                      activeChannel() === ch().id
                        ? 'text-xs text-primary-foreground'
                        : 'text-xs text-muted-foreground'
                    }
                  >
                    *
                  </Text>
                </If>
              </View>
            </BaseButton>
          )}
        </Each>
      </View>

      <SettingsSectionCard
        title={tr(currentMeta().labelKey)}
        description={tr(currentMeta().descriptionKey)}
        action={
          <View class="flex-row items-center gap-2">
            <If when={currentState().loading}>
              <Spinner size={14} />
            </If>
            <Switch
              checked={currentState().draft.remoteEnabled}
              disabled={!currentState().loaded || currentState().loading}
              onChange={(v) => {
                const ch = activeChannel()
                updateChannelDraft(ch, (d) => ({ ...d, remoteEnabled: v }))
              }}
            />
          </View>
        }
      >
        <View class="flex-row items-center gap-2 flex-wrap">
          <StatusPill
            status={
              isRuntimeConnected() ? 'connected' : runtimeStateText() === 'error' ? 'error' : 'idle'
            }
            label={runtimeStateLabel(runtimeStateText())}
          />
          <Badge
            label={`${tr('settings.remote.remoteControl.defaultAgent')}: ${currentAgentLabel()}`}
            variant="secondary"
          />
          <Badge label={formatChannelOverview(activeChannel(), currentState())} variant="outline" />
          <If when={Boolean(currentState().pairCode)}>
            <Badge
              label={`${tr('settings.remote.remoteControl.pairCode')}: ${currentState().pairCode}`}
              variant="info"
            />
          </If>
        </View>

        <If when={Boolean(currentState().loadError)}>
          <InlineError message={currentState().loadError!} />
        </If>

        <If when={Boolean(runtimeLastError())}>
          <InlineError message={runtimeLastError()!} />
        </If>

        <If when={activeChannel() === 'telegram' || activeChannel() === 'discord'}>
          <Input
            label={
              activeChannel() === 'discord'
                ? tr('settings.remote.discord.botToken')
                : tr('settings.remote.telegram.botToken')
            }
            masked
            readonly={!currentState().loaded}
            value={currentState().draft.botToken}
            placeholder={
              activeChannel() === 'discord'
                ? tr('settings.remote.discord.botTokenPlaceholder')
                : tr('settings.remote.telegram.botTokenPlaceholder')
            }
            onChange={(v) => {
              const ch = activeChannel()
              updateChannelDraft(ch, (d) => ({ ...d, botToken: v }))
            }}
          />
        </If>

        <If when={activeChannel() === 'feishu'}>
          <Select
            label={tr('settings.remote.feishu.brand')}
            value={currentState().draft.brand}
            items={[
              { value: 'feishu', title: tr('settings.remote.feishu.brandFeishu') },
              { value: 'lark', title: tr('settings.remote.feishu.brandLark') }
            ]}
            onChange={(v) => {
              if (v === 'feishu' || v === 'lark') {
                updateChannelDraft('feishu', (d) => ({ ...d, brand: v }))
              }
            }}
          />
          <View class="flex-row gap-3">
            <Input
              label={tr('settings.remote.feishu.appId')}
              readonly={!currentState().loaded}
              value={currentState().draft.appId}
              placeholder={tr('settings.remote.feishu.appIdPlaceholder')}
              class="flex-1"
              onChange={(v) => updateChannelDraft('feishu', (d) => ({ ...d, appId: v }))}
            />
            <Input
              label={tr('settings.remote.feishu.appSecret')}
              masked
              readonly={!currentState().loaded}
              value={currentState().draft.appSecret}
              placeholder={tr('settings.remote.feishu.appSecretPlaceholder')}
              class="flex-1"
              onChange={(v) => updateChannelDraft('feishu', (d) => ({ ...d, appSecret: v }))}
            />
          </View>
          <View class="flex-row gap-3">
            <Input
              label={tr('settings.remote.feishu.verificationToken')}
              masked
              readonly={!currentState().loaded}
              value={currentState().draft.verificationToken}
              placeholder={tr('settings.remote.feishu.verificationTokenPlaceholder')}
              class="flex-1"
              onChange={(v) =>
                updateChannelDraft('feishu', (d) => ({ ...d, verificationToken: v }))
              }
            />
            <Input
              label={tr('settings.remote.feishu.encryptKey')}
              masked
              readonly={!currentState().loaded}
              value={currentState().draft.encryptKey}
              placeholder={tr('settings.remote.feishu.encryptKeyPlaceholder')}
              class="flex-1"
              onChange={(v) => updateChannelDraft('feishu', (d) => ({ ...d, encryptKey: v }))}
            />
          </View>
          <SettingsFieldRow
            label={tr('settings.remote.feishu.streamingCards')}
            description={tr('settings.remote.feishu.streamingCardsDescription')}
            control={
              <Switch
                checked={currentState().draft.enableStreamingCards}
                disabled={!currentState().loaded}
                onChange={(v) =>
                  updateChannelDraft('feishu', (d) => ({ ...d, enableStreamingCards: v }))
                }
              />
            }
          />
        </If>

        <If when={activeChannel() === 'qqbot'}>
          <View class="flex-row gap-3">
            <Input
              label={tr('settings.remote.qqbot.appId')}
              readonly={!currentState().loaded}
              value={currentState().draft.appId}
              placeholder={tr('settings.remote.qqbot.appIdPlaceholder')}
              class="flex-1"
              onChange={(v) => updateChannelDraft('qqbot', (d) => ({ ...d, appId: v }))}
            />
            <Input
              label={tr('settings.remote.qqbot.clientSecret')}
              masked
              readonly={!currentState().loaded}
              value={currentState().draft.appSecret}
              placeholder={tr('settings.remote.qqbot.clientSecretPlaceholder')}
              class="flex-1"
              onChange={(v) => updateChannelDraft('qqbot', (d) => ({ ...d, appSecret: v }))}
            />
          </View>
        </If>

        {/* M03: Independent Default Agent selector for every remote channel */}
        <Select
          testID={`remote-default-agent-${activeChannel()}`}
          label={tr('settings.remote.remoteControl.defaultAgent')}
          placeholder={tr('settings.remote.remoteControl.defaultAgentPlaceholder')}
          value={currentState().draft.defaultAgentId}
          items={agentSelectItems()}
          disabled={!currentState().loaded}
          onChange={(v) => {
            if (!v) return
            const ch = activeChannel()
            updateChannelDraft(ch, (d) => ({ ...d, defaultAgentId: v }))
          }}
        />

        <View class="gap-1.5">
          <View class="flex-row items-end gap-2">
            <Input
              label={tr('settings.remote.remoteControl.defaultWorkdir')}
              readonly={!currentState().loaded}
              value={currentState().draft.defaultWorkdir}
              placeholder={tr('settings.remote.remoteControl.defaultWorkdirPlaceholder')}
              class="flex-1"
              onChange={(v) => {
                const ch = activeChannel()
                updateChannelDraft(ch, (d) => ({ ...d, defaultWorkdir: v }))
              }}
            />
            <Button
              variant="outline"
              size="sm"
              icon="folder-open"
              label={tr('common.open')}
              disabled={!currentState().loaded}
              onPress={() => void pickDefaultWorkdir()}
            />
          </View>
          <Text class="text-xs text-muted-foreground">
            {tr('settings.remote.remoteControl.defaultWorkdirHelper')}
          </Text>
        </View>

        {/* Pairing actions for pairable channels */}
        <If when={currentMeta().pairable}>
          <View class="rounded-lg border border-border bg-background p-3 gap-2">
            <View class="flex-row items-center justify-between gap-2 flex-wrap">
              <View class="gap-0.5 flex-1">
                <Text class="text-xs font-medium text-foreground">
                  {tr('settings.remote.remoteControl.pairCode')}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {currentMeta().pairInstructionKey
                    ? tr(currentMeta().pairInstructionKey!)
                    : tr('settings.remote.remoteControl.noPairCode')}
                </Text>
              </View>
              <View class="flex-row items-center gap-1.5">
                <Button
                  variant="outline"
                  size="sm"
                  icon="key"
                  label={tr('settings.remote.remoteControl.openPairDialog')}
                  loading={pairCodeBusy()}
                  onPress={() => void createPairCodeForActive()}
                />
                <If when={Boolean(currentState().pairCode)}>
                  <Button
                    variant="ghost"
                    size="sm"
                    icon="x"
                    label={tr('common.clear')}
                    disabled={pairCodeBusy()}
                    onPress={() => void clearPairCodeForActive()}
                  />
                </If>
              </View>
            </View>
            <If when={Boolean(currentState().pairCode)}>
              <View class="flex-row items-center justify-between gap-2 rounded-md border border-border bg-card px-3 py-2">
                <View class="gap-0.5 flex-1">
                  <Text class="text-xs font-mono text-foreground">
                    {`/pair ${currentState().pairCode}`}
                  </Text>
                  <If when={Boolean(currentState().pairCodeExpiresAt)}>
                    <Text class="text-xs text-muted-foreground">
                      {tr('settings.remote.remoteControl.pairCodeExpiresAt', {
                        time: new Date(currentState().pairCodeExpiresAt!).toLocaleTimeString()
                      })}
                    </Text>
                  </If>
                </View>
                <Button
                  variant="ghost"
                  size="sm"
                  icon="copy"
                  label={tr('common.copy')}
                  onPress={() => {
                    void Clipboard.writeText(`/pair ${currentState().pairCode}`)
                    pushToast({ title: tr('common.copy'), tone: 'success', durationMs: 1400 })
                  }}
                />
              </View>
            </If>
          </View>
        </If>

        {/* K02: Feishu / Lark OAuth full lifecycle panel */}
        <If when={activeChannel() === 'feishu'}>
          <View class="rounded-lg border border-border bg-background p-3 gap-2.5">
            <View class="flex-row items-center justify-between gap-2 flex-wrap">
              <View class="gap-0.5 flex-1 min-w-0">
                <View class="flex-row items-center gap-2 flex-wrap">
                  <Text class="text-xs font-medium text-foreground">
                    {tr('settings.remote.feishu.scanAuthTitle')}
                  </Text>
                  <Badge
                    label={feishuBrandLabel(
                      feishuAuthPhase() === 'idle'
                        ? currentState().draft.brand
                        : feishuAuthTargetBrand()
                    )}
                    variant="outline"
                  />
                  <If when={feishuAuthPhase() !== 'idle'}>
                    <StatusPill
                      status={
                        feishuAuthPhase() === 'authorized'
                          ? 'connected'
                          : feishuAuthPhase() === 'failed'
                            ? 'error'
                            : 'idle'
                      }
                      label={feishuAuthPhase()}
                    />
                  </If>
                </View>
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.remote.feishu.scanAuthDescription')}
                </Text>
              </View>
              <View class="flex-row items-center gap-1.5">
                <If when={feishuAuthPhase() === 'starting' || feishuAuthPhase() === 'waiting'}>
                  <Button
                    variant="outline"
                    size="sm"
                    icon="x"
                    label={tr('common.cancel')}
                    onPress={() => void cancelFeishuOAuth()}
                  />
                </If>
                <Button
                  testID="feishu-oauth-start-btn"
                  variant="outline"
                  size="sm"
                  icon={
                    feishuAuthPhase() === 'failed' || feishuAuthPhase() === 'cancelled'
                      ? 'refresh-cw'
                      : 'external-link'
                  }
                  label={
                    feishuAuthPhase() === 'failed' || feishuAuthPhase() === 'cancelled'
                      ? tr('common.retry')
                      : tr('settings.remote.feishu.startScanAuth')
                  }
                  loading={feishuAuthPhase() === 'starting' || feishuAuthPhase() === 'waiting'}
                  disabled={
                    !currentState().loaded ||
                    feishuAuthPhase() === 'starting' ||
                    feishuAuthPhase() === 'waiting'
                  }
                  onPress={() => void startFeishuOAuth()}
                />
              </View>
            </View>

            <If when={feishuAuthPhase() === 'waiting'}>
              <View class="flex-row items-center gap-2">
                <Spinner size={14} />
                <Text class="text-xs text-muted-foreground">
                  {feishuAuthMessage() || tr('settings.remote.feishu.scanAuthWaiting')}
                </Text>
              </View>
            </If>

            <If when={feishuAuthPhase() !== 'waiting' && Boolean(feishuAuthMessage())}>
              <Text class="text-xs text-foreground">{feishuAuthMessage()}</Text>
            </If>

            <If when={Boolean(feishuAuthOpenId())}>
              <Badge
                label={tr('settings.remote.feishu.authSuccessDescription', {
                  openId: feishuAuthOpenId()!
                })}
                variant="info"
              />
            </If>

            <If when={Boolean(feishuAuthUrl())}>
              <View class="rounded-md border border-border bg-card p-2.5 gap-2">
                <Text class="text-xs text-muted-foreground">{feishuAuthUrl()}</Text>
                <View class="flex-row items-center gap-1.5">
                  <Button
                    variant="outline"
                    size="sm"
                    icon="external-link"
                    label={tr('common.open')}
                    onPress={() => {
                      const url = feishuAuthUrl()
                      if (url) void openUrl(url)
                    }}
                  />
                  <Button
                    variant="ghost"
                    size="sm"
                    icon="copy"
                    label={tr('common.copy')}
                    onPress={() => {
                      const url = feishuAuthUrl()
                      if (url) {
                        void Clipboard.writeText(url)
                        pushToast({ title: tr('common.copy'), tone: 'success', durationMs: 1400 })
                      }
                    }}
                  />
                </View>
              </View>
            </If>

            <If when={Boolean(feishuAuthRedirectUri())}>
              <Text class="text-xs text-muted-foreground">
                {`${tr('settings.remote.feishu.oauthRedirectUri')} ${feishuAuthRedirectUri()}`}
              </Text>
            </If>

            <If when={Boolean(feishuAuthError())}>
              <InlineError message={feishuAuthError()!} />
            </If>
          </View>
        </If>

        {/* K01: Weixin iLink login trigger & accounts list */}
        <If when={activeChannel() === 'weixin-ilink'}>
          <View class="rounded-lg border border-border bg-background p-3 gap-2.5">
            <View class="flex-row items-center justify-between gap-2 flex-wrap">
              <View class="gap-0.5 flex-1">
                <Text class="text-xs font-medium text-foreground">
                  {tr('settings.remote.weixinIlink.accountsTitle')}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.remote.weixinIlink.loginDescription')}
                </Text>
              </View>
              <Button
                testID="weixin-ilink-login-btn"
                variant="primary"
                size="sm"
                icon="external-link"
                label={tr('settings.remote.weixinIlink.connectButton')}
                loading={wxPhase() === 'starting'}
                onPress={() => void startWeixinLogin(false)}
              />
            </View>

            <If when={Boolean(weixinStatus())}>
              <Text class="text-xs text-muted-foreground">
                {tr('settings.remote.weixinIlink.statusSummary', {
                  accounts: weixinStatus()!.accountCount,
                  connected: weixinStatus()!.connectedAccountCount,
                  bindings: weixinStatus()!.bindingCount
                })}
              </Text>
            </If>

            <If when={weixinAccounts().length === 0}>
              <Text class="text-xs text-muted-foreground">
                {tr('settings.remote.weixinIlink.noAccounts')}
              </Text>
            </If>

            <Each of={weixinAccounts()}>
              {(account) => (
                <View class="rounded-md border border-border bg-card p-2.5 gap-2">
                  <View class="flex-row items-center justify-between gap-2">
                    <View class="gap-0.5 flex-1 min-w-0">
                      <View class="flex-row items-center gap-2 flex-wrap">
                        <Text class="text-xs font-medium text-foreground truncate">
                          {account().accountId}
                        </Text>
                        <StatusPill
                          status={
                            account().connected
                              ? 'connected'
                              : account().state === 'error'
                                ? 'error'
                                : 'idle'
                          }
                          label={runtimeStateLabel(account().state)}
                        />
                        <Badge
                          label={tr('settings.remote.weixinIlink.accountBindings', {
                            count: account().bindingCount
                          })}
                          variant="outline"
                        />
                      </View>
                      <Text class="text-xs text-muted-foreground">
                        {tr('settings.remote.weixinIlink.ownerUserId', {
                          ownerUserId: account().ownerUserId
                        })}
                      </Text>
                    </View>
                    <Switch
                      checked={account().enabled}
                      onChange={(v) => void toggleWeixinAccountEnabled(account().accountId, v)}
                    />
                  </View>
                  <If when={Boolean(account().lastError)}>
                    <InlineError message={account().lastError!} />
                  </If>
                  <View class="flex-row items-center gap-1.5">
                    <Button
                      variant="outline"
                      size="sm"
                      icon="refresh-cw"
                      label={tr('settings.remote.weixinIlink.restartAccount')}
                      loading={wxAccountActionId() === account().accountId}
                      onPress={() => void restartWeixinAccount(account().accountId)}
                    />
                    <Button
                      variant="ghost"
                      size="sm"
                      icon="trash-2"
                      label={tr('settings.remote.weixinIlink.removeAccount')}
                      disabled={wxAccountActionId() === account().accountId}
                      onPress={() => removeWxAccountTarget.set(account())}
                    />
                  </View>
                </View>
              )}
            </Each>
          </View>
        </If>
      </SettingsSectionCard>

      {/* K03: Inspect & revoke individual session bindings */}
      <SettingsSectionCard
        title={`${tr('settings.remote.remoteControl.sessionBindingsTitle')} (${currentState().bindings.length})`}
        description={tr('settings.remote.remoteControl.sessionBindingsDescription')}
      >
        <If when={currentState().bindings.length === 0}>
          <Text class="text-xs text-muted-foreground">
            {tr('settings.remote.remoteControl.bindingsEmpty')}
          </Text>
        </If>
        <Each of={currentState().bindings}>
          {(binding) => (
            <View class="rounded-lg border border-border bg-background p-3 flex-row items-center justify-between gap-3">
              <View class="gap-1 flex-1 min-w-0">
                <View class="flex-row items-center gap-2 flex-wrap">
                  <Badge label={bindingKindLabel(binding().kind)} variant="secondary" />
                  <Text class="text-xs font-medium text-foreground truncate">
                    {formatEndpointDisplay(binding())}
                  </Text>
                </View>
                <Text class="text-xs text-muted-foreground truncate">
                  {`Key: ${binding().endpointKey} · Session: ${binding().sessionId}`}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {new Date(binding().updatedAt).toLocaleString()}
                </Text>
              </View>
              <Button
                variant="ghost"
                size="sm"
                icon="trash-2"
                label={tr('common.delete')}
                onPress={() =>
                  revokeBindingTarget.set({
                    channel: activeChannel(),
                    binding: binding()
                  })
                }
              />
            </View>
          )}
        </Each>
      </SettingsSectionCard>

      {/* K03: Inspect & revoke individual authorized principals for pairable channels */}
      <If when={currentMeta().pairable}>
        <SettingsSectionCard
          title={`${tr('settings.remote.remoteControl.authorizedPrincipalsTitle')} (${authorizedPrincipals().length})`}
          description={tr('settings.remote.remoteControl.authorizedPrincipalsDescription', {
            channel: tr(currentMeta().labelKey)
          })}
        >
          <If when={authorizedPrincipals().length === 0}>
            <Text class="text-xs text-muted-foreground">
              {tr('settings.remote.remoteControl.authorizedPrincipalsEmpty')}
            </Text>
          </If>
          <Each of={authorizedPrincipals()}>
            {(principal) => (
              <View class="rounded-lg border border-border bg-background px-3 py-2 flex-row items-center justify-between gap-2">
                <View class="flex-row items-center gap-2 flex-1 min-w-0">
                  <If when={Boolean(principal().kind)}>
                    <Badge label={bindingKindLabel(principal().kind!)} variant="outline" />
                  </If>
                  <Text class="text-xs font-mono text-foreground truncate">
                    {principal().label}
                  </Text>
                </View>
                <Button
                  variant="ghost"
                  size="sm"
                  icon="trash-2"
                  label={tr('common.delete')}
                  onPress={() => {
                    const ch = activeChannel()
                    if (isPairableChannel(ch)) {
                      revokePrincipalTarget.set({ channel: ch, principal: principal() })
                    }
                  }}
                />
              </View>
            )}
          </Each>
        </SettingsSectionCard>
      </If>

      {/* K01: Weixin iLink Login Dialog */}
      <Dialog
        open={wxDialogOpen()}
        width={480}
        title={tr('settings.remote.weixinIlink.loginDialogTitle')}
        description={tr('settings.remote.weixinIlink.loginDialogDescription')}
        onClose={closeWeixinLoginDialog}
        footer={
          <>
            <Button
              variant="outline"
              icon="refresh-cw"
              label={tr('settings.remote.weixinIlink.refreshQrCode')}
              disabled={wxPhase() === 'starting'}
              onPress={() => void startWeixinLogin(true)}
            />
            <Button
              variant="outline"
              label={tr('common.cancel')}
              onPress={closeWeixinLoginDialog}
            />
          </>
        }
      >
        <View class="gap-3">
          <If when={wxPhase() === 'starting' || wxPhase() === 'waiting'}>
            <View class="flex-row items-center gap-2">
              <Spinner size={14} />
              <Text class="text-xs text-muted-foreground">
                {wxMessage() || tr('common.loading')}
              </Text>
            </View>
          </If>

          <If when={Boolean(wxLoginUrl())}>
            <View class="rounded-lg border border-border bg-background p-3 gap-2">
              <Text class="text-xs text-foreground">{wxLoginUrl()}</Text>
              <View class="flex-row items-center gap-2">
                <Button
                  variant="outline"
                  size="sm"
                  icon="external-link"
                  label={tr('common.open')}
                  onPress={() => {
                    const url = wxLoginUrl()
                    if (url) void openUrl(url)
                  }}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  icon="copy"
                  label={tr('common.copy')}
                  onPress={() => {
                    const url = wxLoginUrl()
                    if (url) {
                      void Clipboard.writeText(url)
                      pushToast({ title: tr('common.copy'), tone: 'success', durationMs: 1400 })
                    }
                  }}
                />
              </View>
            </View>
          </If>

          <If when={Boolean(wxError())}>
            <InlineError message={wxError()!} />
          </If>
        </View>
      </Dialog>

      {/* K03: Confirm revoke single binding */}
      <ConfirmDialog
        open={Boolean(revokeBindingTarget())}
        title={tr('common.delete')}
        description={
          revokeBindingTarget()
            ? `${formatEndpointDisplay(revokeBindingTarget()!.binding)} (${revokeBindingTarget()!.binding.endpointKey}) · Session: ${revokeBindingTarget()!.binding.sessionId}`
            : ''
        }
        confirmLabel={tr('common.delete')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={revokingBinding()}
        onConfirm={() => void confirmRevokeBinding()}
        onCancel={() => {
          if (!revokingBinding()) revokeBindingTarget.set(null)
        }}
      />

      {/* K03: Confirm revoke single authorized principal */}
      <ConfirmDialog
        open={Boolean(revokePrincipalTarget())}
        title={tr('common.delete')}
        description={revokePrincipalTarget()?.principal.label ?? ''}
        confirmLabel={tr('common.delete')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={revokingPrincipal()}
        onConfirm={() => void confirmRevokePrincipal()}
        onCancel={() => {
          if (!revokingPrincipal()) revokePrincipalTarget.set(null)
        }}
      />

      {/* K01: Confirm remove Weixin iLink account */}
      <ConfirmDialog
        open={Boolean(removeWxAccountTarget())}
        title={tr('settings.remote.weixinIlink.removeAccount')}
        description={removeWxAccountTarget()?.accountId ?? ''}
        confirmLabel={tr('common.delete')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={removingWxAccount()}
        onConfirm={() => void confirmRemoveWeixinAccount()}
        onCancel={() => {
          if (!removingWxAccount()) removeWxAccountTarget.set(null)
        }}
      />
    </SettingsPageShell>
  )
}

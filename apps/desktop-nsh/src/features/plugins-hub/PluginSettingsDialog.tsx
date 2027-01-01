import { cleanup, effect, openUrl, platform, Scroll, signal, Text, token, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import {
  countGrantedFreefallPermissions,
  FREEFALL_PERMISSION_ORDER,
  getFirstMissingFreefallPermission,
  getFreefallPermissionState,
  parseFreefallPermissionsSnapshot,
  type FreefallPermissionKey,
  type FreefallPermissionsSnapshot,
  type FreefallPermissionState,
  type MacosAccessibilityTier
} from '@shared/freefallPermissions'
import { NOWLEDGE_PLUGIN_ID, type NowledgePluginState } from '@shared/types/nowledgeMemPlugin'
import {
  CUA_PLUGIN_ID,
  FREEFALL_PLUGIN_ID,
  isComputerUsePluginId,
  type PluginListItem,
  type PluginMcpRuntimeStatus
} from '@shared/types/plugin'
import {
  coreStatus,
  createMcpClient,
  createNowledgeMemClient,
  createPluginClient,
  offlinePreviewMode
} from '../../api'
import {
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  Icon,
  InlineError,
  Input,
  pushToast,
  SectionCard,
  Select,
  StatusPill,
  Switch,
  tr,
  type IconName
} from '../../ui'
import { UserPluginInstallDialog } from './UserPluginInstallDialog'

const FEISHU_PLUGIN_ID = 'com.deepchat.plugins.feishu'
const MEMCODE_PLUGIN_ID = 'com.deepchat.plugins.memcode'
const DEFAULT_MEMCODE_URL = 'https://mcp.memcode.in/mcp'

const FALLBACK_SETTINGS_URLS: Record<FreefallPermissionKey, string> = {
  screen_recording: 'x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture',
  accessibility: 'x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility',
  input_monitoring: 'x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent'
}

const FEISHU_PRESET_ITEMS = [
  { value: 'preset.default', title: 'preset.default' },
  { value: 'preset.light', title: 'preset.light' },
  { value: 'preset.im.default', title: 'preset.im.default' },
  { value: 'preset.base.default', title: 'preset.base.default' },
  { value: 'preset.doc.default', title: 'preset.doc.default' },
  { value: 'preset.task.default', title: 'preset.task.default' },
  { value: 'preset.calendar.default', title: 'preset.calendar.default' }
]

interface MemcodeAuthSnapshot {
  serverId: string
  baseUrl: string
  auth: {
    state: string
    authenticated: boolean
    error?: string
  }
}

interface CuaPermissionSummary {
  accessibility?: string
  uia?: string
  postMessage?: string
  error?: string
}

export interface PluginDetailViewProps {
  pluginId: string
  pluginName: string
  initialEnabled?: boolean
  onBack: () => void
  onChanged?: () => void
  onModalOpenChange?: (open: boolean) => void
}

export interface PluginSettingsDialogProps {
  open: boolean
  pluginId: string | null
  pluginName: string
  onClose: () => void
  onChanged?: () => void
}

export function getPluginIconName(pluginId: string): IconName {
  if (pluginId === FREEFALL_PLUGIN_ID || pluginId === 'official-freefall') return 'monitor'
  if (pluginId === CUA_PLUGIN_ID || pluginId === 'official-cua') return 'monitor'
  if (pluginId === FEISHU_PLUGIN_ID) return 'message-square'
  if (pluginId === NOWLEDGE_PLUGIN_ID) return 'brain'
  if (pluginId === MEMCODE_PLUGIN_ID) return 'code'
  return 'puzzle'
}

export function getPluginDisplayDescription(
  pluginId: string,
  fallbackPublisher?: string,
  fallbackVersion?: string,
  userDescription?: string
): string {
  if (pluginId === FREEFALL_PLUGIN_ID || pluginId === 'official-freefall') {
    return tr('settings.pluginsHub.freefallDescription')
  }
  if (pluginId === CUA_PLUGIN_ID || pluginId === 'official-cua') {
    return tr('settings.pluginsHub.cuaDescription')
  }
  if (pluginId === FEISHU_PLUGIN_ID) {
    return tr('settings.remote.feishu.description')
  }
  if (pluginId === NOWLEDGE_PLUGIN_ID) {
    return tr('settings.nowledgePlugin.summary')
  }
  if (pluginId === MEMCODE_PLUGIN_ID) {
    return `${DEFAULT_MEMCODE_URL} · ${tr('settings.mcp.httpServer')}`
  }
  if (userDescription) return userDescription
  if (fallbackPublisher && fallbackVersion) return `${fallbackPublisher} · v${fallbackVersion}`
  return ''
}

function formatMcpServerStateLabel(server: PluginMcpRuntimeStatus, isComputerUse: boolean): string {
  if (server.lifecycleState === 'quarantined') {
    return tr('settings.plugins.runtimeStates.quarantined')
  }
  if (server.running) return tr('settings.plugins.runtimeStates.running')
  if (!server.enabled) return tr('common.disabled')
  if (server.lifecycleState === 'error') return tr('settings.plugins.runtimeStates.error')
  if (isComputerUse) return tr('settings.plugins.runtimeStates.readyOnDemand')
  return tr('settings.plugins.runtimeStates.installed')
}

function buildOfflineDetail(id: string, name: string, enabled: boolean): PluginListItem {
  return {
    id,
    name: name || id,
    version: '1.0.0',
    publisher: 'DeepChat',
    installed: true,
    enabled,
    trusted: true,
    trustState: 'trusted',
    official: true,
    capabilities: ['runtime.manage', 'mcp.register', 'skills.register']
  }
}

/**
 * Clean inline full-page Plugin Detail & Settings view rendered directly inside PluginsHubView.
 * All plugin configuration, permissions, OAuth, and bundled MCP toggles stay owned here
 * without ever jumping to Settings -> MCP.
 */
export function PluginDetailView(props: PluginDetailViewProps) {
  const detail = signal<PluginListItem | null>(
    offlinePreviewMode()
      ? buildOfflineDetail(props.pluginId, props.pluginName, Boolean(props.initialEnabled))
      : null
  )
  const loading = signal(false)
  const pending = signal(false)
  const togglingPlugin = signal(false)
  const togglingServerId = signal<string | null>(null)
  const errorMessage = signal<string | null>(null)
  const varDrafts = signal<Record<string, string>>({})
  const runtimeFeedback = signal<{ ok: boolean; message: string } | null>(null)
  const techDetailsOpen = signal(false)
  const uninstallConfirmOpen = signal(false)
  const updateDialogOpen = signal(false)

  // Freefall inline permissions state
  const freefallSnap = signal<FreefallPermissionsSnapshot | null>(null)
  const freefallChecking = signal(false)
  const openingPerm = signal<FreefallPermissionKey | null>(null)

  // CUA permissions state
  const cuaPerms = signal<CuaPermissionSummary | null>(null)
  const cuaChecking = signal(false)

  // Feishu config state
  const feishuBrand = signal<'feishu' | 'lark'>('feishu')
  const feishuAppId = signal('')
  const feishuAppSecret = signal('')
  const feishuHasSecret = signal(false)
  const feishuPreset = signal('preset.default')
  const feishuSaving = signal(false)

  // Nowledge Mem state
  const nowledgeState = signal<NowledgePluginState | null>(null)
  const nowledgeLoading = signal(false)
  const nowledgeBusy = signal(false)
  const nowledgeUrl = signal('http://127.0.0.1:14242')
  const nowledgeApiKey = signal('')
  const nowledgeMsg = signal<string | null>(null)
  const nowledgeClearOpen = signal(false)

  // Memcode OAuth state
  const memcodeState = signal<MemcodeAuthSnapshot>({
    serverId: 'memcode-connection',
    baseUrl: DEFAULT_MEMCODE_URL,
    auth: { state: 'none', authenticated: false }
  })
  const memcodeBusy = signal(false)
  const memcodeCallbackOpen = signal(false)
  const memcodeCallbackUrl = signal('')
  let memcodeAuthSeq = 0
  let memcodeAuthGeneration = 0
  let memcodeAwaitingAuth = false
  let memcodeStartingAuthGeneration: number | null = null
  let memcodeSubmittingManualGeneration: number | null = null
  let memcodeDeferredAuthSuccessGeneration: number | null = null

  const isFreefall = () =>
    props.pluginId === FREEFALL_PLUGIN_ID || props.pluginId === 'official-freefall'
  const isCua = () => props.pluginId === CUA_PLUGIN_ID || props.pluginId === 'official-cua'
  const isComputerUse = () => isFreefall() || isCua() || isComputerUsePluginId(props.pluginId)
  const isFeishu = () => props.pluginId === FEISHU_PLUGIN_ID
  const isNowledge = () => props.pluginId === NOWLEDGE_PLUGIN_ID
  const isMemcode = () => props.pluginId === MEMCODE_PLUGIN_ID

  effect(() => {
    const anyModal = uninstallConfirmOpen() || updateDialogOpen() || nowledgeClearOpen()
    props.onModalOpenChange?.(anyModal)
  })

  const checkFreefallPermissions = async (fresh = false) => {
    if (freefallChecking() || coreStatus().state !== 'ready') return
    freefallChecking.set(true)
    try {
      const res = await createPluginClient().invokeAction({
        pluginId: FREEFALL_PLUGIN_ID,
        actionId: 'runtime.checkPermissions',
        ...(fresh ? { payload: { fresh: true } } : {})
      })
      const parsed = parseFreefallPermissionsSnapshot(res.data)
      if (parsed) {
        freefallSnap.set(parsed)
      } else if (!res.ok) {
        freefallSnap.set({
          platform: 'darwin',
          accessibility: 'unknown',
          screenRecording: 'unknown',
          inputMonitoring: 'unknown',
          checkedAt: Date.now(),
          error: res.error || tr('settings.plugins.actionFailed')
        })
      }
    } catch (err) {
      freefallSnap.set({
        platform: 'darwin',
        accessibility: 'unknown',
        screenRecording: 'unknown',
        inputMonitoring: 'unknown',
        checkedAt: Date.now(),
        error: err instanceof Error ? err.message : tr('settings.plugins.actionFailed')
      })
    } finally {
      freefallChecking.set(false)
    }
  }

  const openFreefallPermission = async (permission: FreefallPermissionKey) => {
    if (openingPerm()) return
    openingPerm.set(permission)
    errorMessage.set(null)
    try {
      if (coreStatus().state === 'ready') {
        const res = await createPluginClient().invokeAction({
          pluginId: FREEFALL_PLUGIN_ID,
          actionId: 'runtime.openPermissionGuide',
          payload: {
            permission,
            openFloatingGuide: false,
            requestSystemRegistration: true
          }
        })
        if (!res.ok) {
          throw new Error(res.error || tr('settings.plugins.actionFailed'))
        }
      } else {
        await openUrl(FALLBACK_SETTINGS_URLS[permission])
      }
    } catch (err) {
      void openUrl(FALLBACK_SETTINGS_URLS[permission]).catch(() => {})
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    } finally {
      openingPerm.set(null)
    }
  }

  const revealFreefallHelper = async () => {
    if (coreStatus().state !== 'ready') return
    errorMessage.set(null)
    try {
      const res = await createPluginClient().invokeAction({
        pluginId: FREEFALL_PLUGIN_ID,
        actionId: 'runtime.revealHelper'
      })
      if (!res.ok) throw new Error(res.error || tr('settings.plugins.actionFailed'))
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    }
  }

  const checkCuaPermissions = async () => {
    if (cuaChecking() || coreStatus().state !== 'ready') return
    cuaChecking.set(true)
    try {
      const res = await createPluginClient().invokeAction({
        pluginId: CUA_PLUGIN_ID,
        actionId: 'runtime.checkPermissions',
        payload: { fresh: true }
      })
      const data = (res.data ?? {}) as Record<string, unknown>
      cuaPerms.set({
        accessibility: typeof data.accessibility === 'string' ? data.accessibility : undefined,
        uia: typeof data.uia === 'string' ? data.uia : undefined,
        postMessage: typeof data.postMessage === 'string' ? data.postMessage : undefined,
        error: typeof data.error === 'string' ? data.error : res.ok ? undefined : res.error
      })
    } catch (err) {
      cuaPerms.set({ error: err instanceof Error ? err.message : String(err) })
    } finally {
      cuaChecking.set(false)
    }
  }

  const loadFeishuConfig = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const res = await createPluginClient().invokeAction({
        pluginId: FEISHU_PLUGIN_ID,
        actionId: 'config.get'
      })
      if (res.ok && res.data && typeof res.data === 'object') {
        const d = res.data as Record<string, unknown>
        feishuBrand.set(d.brand === 'lark' ? 'lark' : 'feishu')
        feishuAppId.set(typeof d.appId === 'string' ? d.appId : '')
        feishuHasSecret.set(Boolean(d.hasAppSecret))
        feishuAppSecret.set('')
        const preset =
          typeof d.toolPreset === 'string'
            ? d.toolPreset
            : typeof d.preset === 'string'
              ? d.preset
              : 'preset.default'
        feishuPreset.set(preset || 'preset.default')
      }
    } catch {
      // ignore initial config load error
    }
  }

  const saveFeishuConfig = async () => {
    if (feishuSaving() || coreStatus().state !== 'ready') return
    feishuSaving.set(true)
    errorMessage.set(null)
    try {
      const res = await createPluginClient().invokeAction({
        pluginId: FEISHU_PLUGIN_ID,
        actionId: 'config.set',
        payload: {
          brand: feishuBrand(),
          appId: feishuAppId().trim(),
          ...(feishuAppSecret().trim() ? { appSecret: feishuAppSecret().trim() } : {}),
          toolPreset: feishuPreset(),
          preset: feishuPreset()
        }
      })
      if (!res.ok) throw new Error(res.error || tr('settings.plugins.actionFailed'))
      if (res.status) detail.set(res.status)
      if (feishuAppSecret().trim()) {
        feishuHasSecret.set(true)
        feishuAppSecret.set('')
      }
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 2000 })
      props.onChanged?.()
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    } finally {
      feishuSaving.set(false)
    }
  }

  const loadNowledgeState = async () => {
    if (coreStatus().state !== 'ready') return
    nowledgeLoading.set(true)
    try {
      const st = await createNowledgeMemClient().getConnections()
      nowledgeState.set(st)
      nowledgeUrl.set(st.connection?.baseUrl || 'http://127.0.0.1:14242')
      nowledgeApiKey.set('')
    } catch (err) {
      errorMessage.set(
        err instanceof Error ? err.message : tr('settings.nowledgePlugin.loadFailed')
      )
    } finally {
      nowledgeLoading.set(false)
    }
  }

  const saveNowledgeConnection = async () => {
    if (nowledgeBusy() || coreStatus().state !== 'ready') return
    const url = nowledgeUrl().trim()
    if (!url) {
      errorMessage.set(tr('settings.nowledgePlugin.serverUrlRequired'))
      return
    }
    nowledgeBusy.set(true)
    errorMessage.set(null)
    nowledgeMsg.set(null)
    try {
      const next = await createNowledgeMemClient().saveConnection({
        baseUrl: url,
        timeout: 30000,
        ...(nowledgeApiKey().trim() ? { apiKey: nowledgeApiKey().trim() } : {})
      })
      nowledgeState.set(next)
      nowledgeApiKey.set('')
      nowledgeMsg.set(tr('settings.nowledgePlugin.verified'))
      pushToast({
        title: tr('settings.nowledgePlugin.verified'),
        tone: 'success',
        durationMs: 2200
      })
      await loadPluginDetail(props.pluginId)
      props.onChanged?.()
    } catch (err) {
      errorMessage.set(
        err instanceof Error ? err.message : tr('settings.nowledgePlugin.saveFailed')
      )
    } finally {
      nowledgeBusy.set(false)
    }
  }

  const clearNowledgeConnections = async () => {
    if (nowledgeBusy() || coreStatus().state !== 'ready') return
    nowledgeBusy.set(true)
    errorMessage.set(null)
    try {
      const next = await createNowledgeMemClient().clearConnections()
      nowledgeState.set(next)
      nowledgeUrl.set('http://127.0.0.1:14242')
      nowledgeApiKey.set('')
      nowledgeMsg.set(null)
      nowledgeClearOpen.set(false)
      await loadPluginDetail(props.pluginId)
      props.onChanged?.()
    } catch (err) {
      errorMessage.set(
        err instanceof Error ? err.message : tr('settings.nowledgePlugin.saveFailed')
      )
    } finally {
      nowledgeBusy.set(false)
    }
  }

  const loadMemcodeAuth = async () => {
    if (coreStatus().state !== 'ready') return
    const reqSeq = memcodeAuthSeq
    try {
      const res = await createPluginClient().invokeAction({
        pluginId: MEMCODE_PLUGIN_ID,
        actionId: 'memcode.getAuthStatus'
      })
      // Discard snapshots that predate a newer auth-changed event or explicit auth action.
      if (reqSeq !== memcodeAuthSeq) return
      if (res.ok && res.data && typeof res.data === 'object') {
        const d = res.data as Record<string, unknown>
        const auth = (d.auth ?? {}) as Record<string, unknown>
        memcodeState.set({
          serverId: typeof d.serverId === 'string' ? d.serverId : 'memcode-connection',
          baseUrl: typeof d.baseUrl === 'string' ? d.baseUrl : DEFAULT_MEMCODE_URL,
          auth: {
            state: typeof auth.state === 'string' ? auth.state : 'none',
            authenticated: Boolean(auth.authenticated),
            error: typeof auth.error === 'string' ? auth.error : undefined
          }
        })
      }
    } catch {
      // ignore
    }
  }

  const startMemcodeAuth = async () => {
    if (memcodeBusy() || coreStatus().state !== 'ready') return
    const generation = ++memcodeAuthGeneration
    memcodeAuthSeq += 1
    memcodeAwaitingAuth = true
    memcodeStartingAuthGeneration = generation
    memcodeDeferredAuthSuccessGeneration = null
    memcodeBusy.set(true)
    errorMessage.set(null)
    try {
      const res = await createPluginClient().invokeAction({
        pluginId: MEMCODE_PLUGIN_ID,
        actionId: 'memcode.startAuth'
      })
      if (memcodeStartingAuthGeneration === generation) {
        memcodeStartingAuthGeneration = null
      }
      if (generation !== memcodeAuthGeneration) return
      if (!res.ok) {
        memcodeAwaitingAuth = false
        throw new Error(res.error || tr('settings.mcp.authFailed'))
      }
      await loadMemcodeAuth()
      if (generation !== memcodeAuthGeneration) return
      if (memcodeState().auth.authenticated) {
        const shouldNotify = memcodeAwaitingAuth
        memcodeAwaitingAuth = false
        memcodeCallbackUrl.set('')
        memcodeCallbackOpen.set(false)
        errorMessage.set(null)
        if (shouldNotify) {
          pushToast({ title: tr('settings.mcp.completeAuthentication'), tone: 'success' })
          props.onChanged?.()
        }
      } else if (memcodeAwaitingAuth) {
        memcodeCallbackOpen.set(true)
      }
    } catch (err) {
      if (generation === memcodeAuthGeneration) {
        memcodeAwaitingAuth = false
        errorMessage.set(err instanceof Error ? err.message : tr('settings.mcp.authFailed'))
      }
    } finally {
      if (memcodeStartingAuthGeneration === generation) {
        memcodeStartingAuthGeneration = null
      }
      memcodeBusy.set(false)
    }
  }

  const completeMemcodeAuth = async () => {
    const cb = memcodeCallbackUrl().trim()
    if (!cb || memcodeBusy() || coreStatus().state !== 'ready') return
    const generation = memcodeAuthGeneration
    memcodeSubmittingManualGeneration = generation
    memcodeDeferredAuthSuccessGeneration = null
    memcodeBusy.set(true)
    errorMessage.set(null)
    try {
      const res = await createPluginClient().invokeAction({
        pluginId: MEMCODE_PLUGIN_ID,
        actionId: 'memcode.completeAuth',
        payload: { callbackUrl: cb }
      })
      if (generation !== memcodeAuthGeneration) return
      if (!res.ok) throw new Error(res.error || tr('settings.mcp.authFailed'))
      memcodeAuthSeq += 1
      memcodeAwaitingAuth = false
      memcodeDeferredAuthSuccessGeneration = null
      memcodeCallbackUrl.set('')
      memcodeCallbackOpen.set(false)
      await loadMemcodeAuth()
      pushToast({ title: tr('settings.mcp.completeAuthentication'), tone: 'success' })
      props.onChanged?.()
    } catch (err) {
      if (generation !== memcodeAuthGeneration) return
      if (memcodeDeferredAuthSuccessGeneration !== generation) {
        await loadMemcodeAuth()
      }
      if (generation !== memcodeAuthGeneration) return
      if (
        memcodeDeferredAuthSuccessGeneration === generation ||
        memcodeState().auth.authenticated
      ) {
        memcodeDeferredAuthSuccessGeneration = null
        memcodeAwaitingAuth = false
        memcodeCallbackUrl.set('')
        memcodeCallbackOpen.set(false)
        errorMessage.set(null)
        if (!memcodeState().auth.authenticated) {
          await loadMemcodeAuth()
        }
        pushToast({ title: tr('settings.mcp.completeAuthentication'), tone: 'success' })
        props.onChanged?.()
        return
      }
      errorMessage.set(err instanceof Error ? err.message : tr('settings.mcp.authFailed'))
    } finally {
      if (memcodeSubmittingManualGeneration === generation) {
        memcodeSubmittingManualGeneration = null
      }
      memcodeBusy.set(false)
    }
  }

  const logoutMemcode = async () => {
    if (memcodeBusy() || coreStatus().state !== 'ready') return
    memcodeAuthGeneration += 1
    memcodeAuthSeq += 1
    memcodeAwaitingAuth = false
    memcodeStartingAuthGeneration = null
    memcodeDeferredAuthSuccessGeneration = null
    memcodeCallbackOpen.set(false)
    memcodeCallbackUrl.set('')
    memcodeBusy.set(true)
    errorMessage.set(null)
    try {
      const res = await createPluginClient().invokeAction({
        pluginId: MEMCODE_PLUGIN_ID,
        actionId: 'memcode.logout'
      })
      if (!res.ok) throw new Error(res.error || tr('settings.plugins.actionFailed'))
      if (res.status) detail.set(res.status)
      await loadMemcodeAuth()
      props.onChanged?.()
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    } finally {
      memcodeBusy.set(false)
    }
  }

  const loadPluginDetail = async (id: string) => {
    if (coreStatus().state !== 'ready') {
      if (offlinePreviewMode()) {
        detail.set(buildOfflineDetail(id, props.pluginName, Boolean(props.initialEnabled)))
      } else {
        detail.set(null)
        errorMessage.set(tr('settings.plugins.loadFailed'))
      }
      return
    }
    loading.set(true)
    errorMessage.set(null)
    try {
      const next = await createPluginClient().getPlugin(id)
      detail.set(next ?? null)
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.loadFailed'))
    } finally {
      loading.set(false)
    }
  }

  effect(() => {
    const id = props.pluginId
    queueMicrotask(() => {
      if (!id) return
      varDrafts.set({})
      runtimeFeedback.set(null)
      errorMessage.set(null)
      techDetailsOpen.set(false)
      nowledgeMsg.set(null)
      memcodeAuthGeneration += 1
      memcodeAuthSeq += 1
      memcodeAwaitingAuth = false
      memcodeStartingAuthGeneration = null
      memcodeCallbackOpen.set(false)
      memcodeCallbackUrl.set('')
      void loadPluginDetail(id).then(() => {
        if (id === FREEFALL_PLUGIN_ID && platform.os === 'macos') {
          void checkFreefallPermissions(false)
        } else if (id === FEISHU_PLUGIN_ID) {
          void loadFeishuConfig()
        } else if (id === NOWLEDGE_PLUGIN_ID) {
          void loadNowledgeState()
        } else if (id === MEMCODE_PLUGIN_ID) {
          void loadMemcodeAuth()
        }
      })
    })
  })

  try {
    const unsubAuth = createMcpClient().onServerAuthChanged((ev) => {
      if (!isMemcode()) return
      const serverName = ev.serverName || ev.status?.serverName
      const status = ev.status
      if (!serverName || !status || serverName !== memcodeState().serverId) return
      if (memcodeStartingAuthGeneration === memcodeAuthGeneration) {
        return
      }
      if (memcodeSubmittingManualGeneration === memcodeAuthGeneration) {
        if (status.authenticated || status.state === 'authenticated') {
          memcodeDeferredAuthSuccessGeneration = memcodeAuthGeneration
        }
        return
      }
      memcodeAuthSeq += 1
      const shouldNotify = memcodeCallbackOpen() || memcodeAwaitingAuth
      memcodeState.update((cur) => ({
        ...cur,
        auth: {
          state: status.state,
          authenticated: Boolean(status.authenticated),
          error: status.error
        }
      }))
      if (status.authenticated || status.state === 'authenticated') {
        memcodeAwaitingAuth = false
        memcodeCallbackUrl.set('')
        memcodeCallbackOpen.set(false)
        errorMessage.set(null)
        if (shouldNotify) {
          pushToast({ title: tr('settings.mcp.completeAuthentication'), tone: 'success' })
          props.onChanged?.()
        }
        void loadMemcodeAuth()
      } else if (status.state === 'error' || status.error) {
        memcodeAwaitingAuth = false
        errorMessage.set(status.error || tr('settings.mcp.authFailed'))
      }
    })
    cleanup(unsubAuth)
  } catch {
    // Bridge not installed in standalone offline preview
  }

  const togglePluginEnabled = async (nextEnabled: boolean) => {
    const cur = detail()
    if (!cur || togglingPlugin()) return
    if (coreStatus().state !== 'ready') {
      if (offlinePreviewMode()) {
        detail.set({ ...cur, enabled: nextEnabled })
        props.onChanged?.()
      }
      return
    }
    togglingPlugin.set(true)
    errorMessage.set(null)
    try {
      const client = createPluginClient()
      const res = nextEnabled
        ? await client.enablePlugin(cur.id)
        : await client.disablePlugin(cur.id)
      if (!res.ok) throw new Error(res.error || tr('settings.plugins.actionFailed'))
      if (res.status) detail.set(res.status)
      else await loadPluginDetail(cur.id)
      props.onChanged?.()
      if (nextEnabled && isFreefall() && platform.os === 'macos') {
        void checkFreefallPermissions(true)
      }
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    } finally {
      togglingPlugin.set(false)
    }
  }

  const toggleBundledMcpServer = async (serverId: string, enabled: boolean) => {
    const cur = detail()
    if (!cur || togglingServerId() || coreStatus().state !== 'ready') return
    togglingServerId.set(serverId)
    errorMessage.set(null)
    try {
      const res = await createPluginClient().invokeAction({
        pluginId: cur.id,
        actionId: 'mcp.setServerEnabled',
        payload: { serverId, enabled }
      })
      if (!res.ok) throw new Error(res.error || tr('settings.plugins.actionFailed'))
      if (res.status) detail.set(res.status)
      else await loadPluginDetail(cur.id)
      props.onChanged?.()
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    } finally {
      togglingServerId.set(null)
    }
  }

  const setDraftValue = (fieldKey: string, val: string) => {
    varDrafts.update((map) => ({ ...map, [fieldKey]: val }))
  }

  const saveMcpVariables = async (pluginId: string, serverName: string, requiredVars: string[]) => {
    if (pending()) return
    if (coreStatus().state !== 'ready') {
      errorMessage.set(tr('settings.plugins.actionFailed'))
      return
    }
    const payload: Record<string, string> = {}
    for (const varName of requiredVars) {
      const val = (varDrafts()[`${serverName}:${varName}`] ?? '').trim()
      if (val) payload[varName] = val
    }
    if (Object.keys(payload).length === 0) {
      errorMessage.set(tr('settings.userPlugins.requiredVariables'))
      return
    }

    pending.set(true)
    errorMessage.set(null)
    try {
      const res = await createPluginClient().configureMcp(pluginId, serverName, payload)
      if (!res.ok) throw new Error(res.error || tr('settings.plugins.actionFailed'))
      if (res.status) detail.set(res.status)
      else await loadPluginDetail(pluginId)
      varDrafts.update((map) => {
        const next = { ...map }
        for (const varName of requiredVars) delete next[`${serverName}:${varName}`]
        return next
      })
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 2000 })
      props.onChanged?.()
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    } finally {
      pending.set(false)
    }
  }

  const runRuntimeAction = async (actionId: 'runtime.test' | 'runtime.retry') => {
    const current = detail()
    if (!current || pending() || coreStatus().state !== 'ready') return
    pending.set(true)
    errorMessage.set(null)
    runtimeFeedback.set(null)
    try {
      const res = await createPluginClient().invokeAction({
        pluginId: current.id,
        actionId
      })
      if (res.status) detail.set(res.status)
      else await loadPluginDetail(current.id)
      if (res.ok) {
        runtimeFeedback.set({ ok: true, message: tr('settings.plugins.runtimeTestPassed') })
      } else {
        runtimeFeedback.set({
          ok: false,
          message: tr('settings.plugins.runtimeTestFailed', {
            error: res.error || tr('settings.plugins.actionFailed')
          })
        })
      }
    } catch (err) {
      runtimeFeedback.set({
        ok: false,
        message: tr('settings.plugins.runtimeTestFailed', {
          error: err instanceof Error ? err.message : String(err)
        })
      })
    } finally {
      pending.set(false)
    }
  }

  const reloadUserPlugin = async () => {
    const current = detail()
    if (!current || pending() || coreStatus().state !== 'ready') return
    pending.set(true)
    errorMessage.set(null)
    try {
      const res = await createPluginClient().invokeAction({
        pluginId: current.id,
        actionId: 'user.reload'
      })
      if (!res.ok) throw new Error(res.error || tr('settings.plugins.actionFailed'))
      if (res.status) detail.set(res.status)
      else await loadPluginDetail(current.id)
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
      props.onChanged?.()
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    } finally {
      pending.set(false)
    }
  }

  const retryHookInvocation = async (invocationId: string) => {
    const current = detail()
    if (!current || pending() || coreStatus().state !== 'ready') return
    pending.set(true)
    errorMessage.set(null)
    try {
      await createPluginClient().retryHook(current.id, invocationId)
      await loadPluginDetail(current.id)
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    } finally {
      pending.set(false)
    }
  }

  const confirmUninstall = async () => {
    const current = detail()
    if (!current || pending() || coreStatus().state !== 'ready') return
    pending.set(true)
    errorMessage.set(null)
    try {
      const res = await createPluginClient().uninstallUserPlugin(current.id)
      if (!res.ok) throw new Error(res.error || tr('settings.plugins.actionFailed'))
      uninstallConfirmOpen.set(false)
      pushToast({
        title: `${tr('settings.userPlugins.uninstall')}: ${current.name}`,
        tone: 'success'
      })
      props.onChanged?.()
      props.onBack()
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    } finally {
      pending.set(false)
    }
  }

  const accessibilityTier = (): MacosAccessibilityTier =>
    freefallSnap()?.accessibilityTier ?? 'legacy'

  const permName = (key: FreefallPermissionKey): string => {
    if (key === 'screen_recording') {
      return tr('settings.plugins.freefallPermissions.items.screenRecording.name')
    }
    if (key === 'input_monitoring') {
      return tr('settings.plugins.freefallPermissions.items.inputMonitoring.name')
    }
    return tr(
      `settings.plugins.freefallPermissions.items.accessibility.names.${accessibilityTier()}`
    )
  }

  const permPurpose = (key: FreefallPermissionKey): string => {
    if (key === 'screen_recording') {
      return tr('settings.plugins.freefallPermissions.items.screenRecording.purpose')
    }
    if (key === 'input_monitoring') {
      return accessibilityTier() === 'protectionOverride'
        ? tr('settings.plugins.freefallPermissions.items.inputMonitoring.purposeProtectionOverride')
        : tr('settings.plugins.freefallPermissions.items.inputMonitoring.purpose')
    }
    return tr('settings.plugins.freefallPermissions.items.accessibility.purpose')
  }

  const permIcon = (key: FreefallPermissionKey): IconName => {
    if (key === 'screen_recording') return 'monitor'
    if (key === 'accessibility') return 'shield-check'
    return 'keyboard'
  }

  const permStatusKind = (state: FreefallPermissionState) => {
    if (state === 'granted') return 'connected' as const
    if (state === 'missing') return 'warning' as const
    return 'idle' as const
  }

  const freefallGrantedCount = () =>
    freefallSnap() ? countGrantedFreefallPermissions(freefallSnap()!) : 0
  const freefallMissingCount = () =>
    Math.max(0, FREEFALL_PERMISSION_ORDER.length - freefallGrantedCount())
  const freefallFirstMissing = () => {
    const snap = freefallSnap()
    if (!snap || snap.error) return null
    return getFirstMissingFreefallPermission(snap)
  }

  return (
    <View testID="plugin-detail-view" class="flex-1 min-h-0 w-full bg-background">
      <View class="px-6 py-3.5 border-b border-border bg-card flex-row items-center justify-between gap-3">
        <View class="flex-row items-center gap-3 flex-1 min-w-0">
          <Button
            testID="plugin-detail-back-btn"
            variant="ghost"
            size="sm"
            icon="arrow-left"
            label={tr('common.back')}
            onPress={props.onBack}
          />
          <View class="h-10 w-10 rounded-xl border border-border bg-muted/50 items-center justify-center shrink-0">
            <Icon name={getPluginIconName(props.pluginId)} size={18} color={token('foreground')} />
          </View>
          <View class="flex-1 min-w-0 gap-0.5">
            <View class="flex-row items-center gap-2 flex-wrap">
              <Text class="text-base font-semibold text-foreground truncate">
                {detail()?.name || props.pluginName || props.pluginId}
              </Text>
              <If when={Boolean(detail()?.version)}>
                <Badge label={`v${detail()!.version}`} variant="outline" />
              </If>
              <If when={Boolean(detail())}>
                <Badge
                  label={
                    detail()!.official
                      ? tr('settings.pluginsHub.builtinCapability')
                      : tr('settings.userPlugins.userPlugin')
                  }
                  variant={detail()!.official ? 'info' : 'outline'}
                />
              </If>
            </View>
            <Text class="text-xs text-muted-foreground truncate">
              {getPluginDisplayDescription(
                props.pluginId,
                detail()?.publisher,
                detail()?.version,
                detail()?.userPlugin?.package.description
              )}
            </Text>
          </View>
        </View>

        <View class="flex-row items-center gap-2.5 shrink-0">
          <StatusPill
            status={detail()?.enabled ? 'connected' : 'idle'}
            label={
              detail()?.enabled
                ? tr('settings.plugins.status.enabled')
                : tr('settings.plugins.status.disabled')
            }
          />
          <Switch
            testID="plugin-detail-enable-switch"
            checked={Boolean(detail()?.enabled)}
            disabled={loading() || togglingPlugin() || !detail()}
            onChange={(v) => void togglePluginEnabled(v)}
          />
        </View>
      </View>

      <Scroll class="flex-1">
        <View class="mx-auto w-full max-w-4xl px-6 py-6 gap-4">
          <If when={loading()}>
            <Text class="text-xs text-muted-foreground py-4">{tr('common.loading')}</Text>
          </If>

          <If when={errorMessage()}>{(err) => <InlineError message={err()} />}</If>

          <If when={Boolean(detail()?.activationError)}>
            <InlineError message={detail()!.activationError!} />
          </If>

          {/* Freefall inline macOS 3-permission checklist */}
          <If when={isFreefall() && platform.os === 'macos'}>
            <SectionCard
              title={tr('settings.plugins.freefallPermissions.title')}
              description={tr('settings.plugins.freefallPermissions.hintLegacy', {
                appName: freefallSnap()?.hostAppName || 'DeepChat'
              })}
              action={
                <View class="flex-row items-center gap-1.5">
                  <If when={Boolean(freefallSnap()) && !freefallSnap()?.error}>
                    <Badge
                      label={
                        freefallMissingCount() === 0
                          ? tr('settings.plugins.freefallPermissions.allReadyBadge')
                          : tr('settings.plugins.freefallPermissions.progressBadge', {
                              granted: freefallGrantedCount(),
                              missing: freefallMissingCount()
                            })
                      }
                      variant={freefallMissingCount() === 0 ? 'success' : 'warning'}
                    />
                  </If>
                  <Button
                    testID="plugin-freefall-recheck-btn"
                    variant="outline"
                    size="sm"
                    icon="refresh-cw"
                    loading={freefallChecking()}
                    label={tr('settings.plugins.freefallPermissions.recheck')}
                    onPress={() => void checkFreefallPermissions(true)}
                  />
                  <If
                    when={Boolean(
                      detail()?.runtime?.helperAppPath || freefallSnap()?.helperAppPath
                    )}
                  >
                    <Button
                      testID="plugin-freefall-reveal-helper-btn"
                      variant="ghost"
                      size="sm"
                      icon="folder"
                      label={tr('settings.plugins.freefallPermissions.revealInFinder')}
                      onPress={() => void revealFreefallHelper()}
                    />
                  </If>
                </View>
              }
            >
              <If when={Boolean(freefallSnap()?.error)}>
                <InlineError message={freefallSnap()!.error!} />
              </If>
              <View class="gap-2">
                <Each of={[...FREEFALL_PERMISSION_ORDER]}>
                  {(key, idx) => {
                    const st = (): FreefallPermissionState => {
                      const snap = freefallSnap()
                      return snap ? getFreefallPermissionState(snap, key()) : 'unknown'
                    }
                    const isNextStep = () => freefallFirstMissing() === key()
                    return (
                      <View class="rounded-lg border border-border bg-background p-3 flex-row items-center justify-between gap-3">
                        <View class="flex-row items-start gap-2.5 flex-1 min-w-0">
                          <View class="h-8 w-8 rounded-lg bg-muted/60 items-center justify-center shrink-0">
                            <Icon
                              name={permIcon(key())}
                              size={15}
                              color={
                                st() === 'granted' ? token('success') : token('muted-foreground')
                              }
                            />
                          </View>
                          <View class="flex-1 min-w-0 gap-0.5">
                            <View class="flex-row items-center gap-1.5 flex-wrap">
                              <Text class="text-xs font-semibold text-foreground">
                                {permName(key())}
                              </Text>
                              <If when={isNextStep()}>
                                <Badge
                                  label={tr('settings.plugins.freefallPermissions.stepTag', {
                                    current: idx() + 1,
                                    total: 3
                                  })}
                                  variant="info"
                                />
                              </If>
                              <StatusPill
                                status={permStatusKind(st())}
                                label={
                                  freefallChecking() && !freefallSnap()
                                    ? tr('settings.plugins.freefallPermissions.states.checking')
                                    : tr(`settings.plugins.freefallPermissions.states.${st()}`)
                                }
                              />
                            </View>
                            <Text class="text-xs text-muted-foreground">{permPurpose(key())}</Text>
                          </View>
                        </View>
                        <If when={st() === 'granted'}>
                          <Text class="text-xs text-muted-foreground shrink-0">
                            {tr('settings.plugins.freefallPermissions.noActionNeeded')}
                          </Text>
                        </If>
                        <If when={st() !== 'granted'}>
                          <Button
                            variant={isNextStep() ? 'primary' : 'outline'}
                            size="sm"
                            icon="external-link"
                            loading={openingPerm() === key()}
                            disabled={freefallChecking() || openingPerm() !== null}
                            label={tr('settings.plugins.freefallPermissions.openSettings')}
                            onPress={() => void openFreefallPermission(key())}
                          />
                        </If>
                      </View>
                    )
                  }}
                </Each>
              </View>
            </SectionCard>
          </If>

          {/* Runtime card (Freefall / CUA / any plugin declaring runtime) */}
          <If when={detail()?.runtime}>
            {(rt) => (
              <SectionCard
                title={tr('settings.plugins.runtime')}
                action={
                  <If when={isComputerUse() && Boolean(detail()?.enabled)}>
                    <View class="flex-row items-center gap-1.5">
                      <If when={isCua()}>
                        <Button
                          variant="outline"
                          size="sm"
                          icon="shield-check"
                          loading={cuaChecking()}
                          label={tr('settings.plugins.freefallPermissions.recheck')}
                          onPress={() => void checkCuaPermissions()}
                        />
                      </If>
                      <Button
                        testID="plugin-runtime-test-btn"
                        variant="outline"
                        size="sm"
                        icon="play"
                        loading={pending()}
                        label={tr('settings.plugins.testRuntime')}
                        onPress={() => void runRuntimeAction('runtime.test')}
                      />
                      <Button
                        testID="plugin-runtime-retry-btn"
                        variant="ghost"
                        size="sm"
                        icon="rotate-ccw"
                        disabled={pending()}
                        label={tr('settings.plugins.retryRuntime')}
                        onPress={() => void runRuntimeAction('runtime.retry')}
                      />
                    </View>
                  </If>
                }
              >
                <View class="flex-row items-center gap-4 flex-wrap">
                  <View class="flex-row items-center gap-1.5">
                    <Text class="text-xs text-muted-foreground">
                      {tr('settings.plugins.runtimeState')}:
                    </Text>
                    <Badge
                      label={tr(`settings.plugins.runtimeStates.${rt().state}`)}
                      variant={
                        rt().state === 'running'
                          ? 'success'
                          : rt().state === 'error'
                            ? 'destructive'
                            : 'outline'
                      }
                    />
                  </View>
                  <If when={Boolean(rt().version)}>
                    <Text class="text-xs text-muted-foreground">
                      {`${tr('settings.plugins.version')}: ${rt().version}`}
                    </Text>
                  </If>
                </View>

                <If when={Boolean(cuaPerms())}>
                  <View class="rounded-md border border-border bg-background p-2.5 gap-1">
                    <If when={Boolean(cuaPerms()?.error)}>
                      <InlineError message={cuaPerms()!.error!} />
                    </If>
                    <View class="flex-row flex-wrap gap-2">
                      <If when={Boolean(cuaPerms()?.uia)}>
                        <Badge label={`UIA: ${cuaPerms()!.uia}`} variant="outline" />
                      </If>
                      <If when={Boolean(cuaPerms()?.postMessage)}>
                        <Badge
                          label={`PostMessage: ${cuaPerms()!.postMessage}`}
                          variant="outline"
                        />
                      </If>
                      <If when={Boolean(cuaPerms()?.accessibility)}>
                        <Badge
                          label={`Accessibility: ${cuaPerms()!.accessibility}`}
                          variant="outline"
                        />
                      </If>
                    </View>
                  </View>
                </If>

                <If when={Boolean(rt().lastError)}>
                  <InlineError message={rt().lastError!} />
                </If>

                <If when={runtimeFeedback()}>
                  {(fb) => (
                    <Badge label={fb().message} variant={fb().ok ? 'success' : 'destructive'} />
                  )}
                </If>

                <If
                  when={
                    isFreefall() &&
                    Boolean(detail()?.enabled) &&
                    freefallMissingCount() > 0 &&
                    Boolean(runtimeFeedback()?.ok)
                  }
                >
                  <Text class="text-xs text-warning">
                    {tr('settings.plugins.freefallPermissions.runtimeOkButMissingPermissions', {
                      missing: freefallMissingCount()
                    })}
                  </Text>
                </If>

                {/* Collapsible technical details keeps raw binary path out of primary body */}
                <View class="pt-1 border-t border-border/60 gap-1.5">
                  <BaseButton
                    testID="plugin-tech-details-toggle"
                    onPress={() => techDetailsOpen.update((v) => !v)}
                    class="flex-row items-center gap-1 self-start py-0.5"
                  >
                    <Icon
                      name={techDetailsOpen() ? 'chevron-down' : 'chevron-right'}
                      size={13}
                      color={token('muted-foreground')}
                    />
                    <Text class="text-xs text-muted-foreground">
                      {tr('settings.userPlugins.technicalDetails')}
                    </Text>
                  </BaseButton>
                  <If when={techDetailsOpen()}>
                    <View class="rounded-md bg-muted/40 border border-border/60 p-2.5 gap-1">
                      <Text class="text-xs font-mono text-muted-foreground">
                        {`ID: ${detail()?.id ?? props.pluginId}`}
                      </Text>
                      <If when={Boolean(rt().command)}>
                        <Text class="text-xs font-mono text-muted-foreground">
                          {`${tr('settings.plugins.command')}: ${rt().command}`}
                        </Text>
                      </If>
                    </View>
                  </If>
                </View>
              </SectionCard>
            )}
          </If>

          {/* Feishu / Lark dedicated configuration card */}
          <If when={isFeishu()}>
            <SectionCard
              title={tr('settings.remote.feishu.title')}
              description={tr('settings.remote.feishu.description')}
            >
              <Select
                testID="feishu-brand-select"
                label={tr('settings.remote.feishu.brand')}
                value={feishuBrand()}
                items={[
                  { value: 'feishu', title: tr('settings.remote.feishu.brandFeishu') },
                  { value: 'lark', title: tr('settings.remote.feishu.brandLark') }
                ]}
                onChange={(val) => feishuBrand.set(val === 'lark' ? 'lark' : 'feishu')}
              />

              <Input
                testID="feishu-app-id-input"
                label={tr('settings.remote.feishu.appId')}
                value={feishuAppId()}
                placeholder={tr('settings.remote.feishu.appIdPlaceholder')}
                onChange={(v) => feishuAppId.set(v)}
              />

              <Input
                testID="feishu-app-secret-input"
                label={tr('settings.remote.feishu.appSecret')}
                masked
                value={feishuAppSecret()}
                placeholder={
                  feishuHasSecret() ? '••••••••' : tr('settings.remote.feishu.appSecretPlaceholder')
                }
                onChange={(v) => feishuAppSecret.set(v)}
              />

              <Select
                testID="feishu-preset-select"
                label="MCP Tool Preset"
                value={feishuPreset()}
                items={FEISHU_PRESET_ITEMS}
                onChange={(val) => feishuPreset.set(val || 'preset.default')}
              />

              <View class="flex-row justify-end">
                <Button
                  testID="feishu-save-btn"
                  variant="primary"
                  size="sm"
                  icon="save"
                  loading={feishuSaving()}
                  label={tr('common.save')}
                  onPress={() => void saveFeishuConfig()}
                />
              </View>
            </SectionCard>
          </If>

          {/* Nowledge Mem dedicated configuration card */}
          <If when={isNowledge()}>
            <SectionCard
              title={tr('settings.nowledgePlugin.title')}
              description={tr('settings.nowledgePlugin.description')}
            >
              <If when={nowledgeLoading()}>
                <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
              </If>
              <If when={!nowledgeLoading()}>
                <View class="gap-3">
                  <If when={Boolean(nowledgeState()?.activationFailed)}>
                    <InlineError message={tr('settings.nowledgePlugin.activationFailed')} />
                  </If>

                  <Input
                    testID="nowledge-base-url-input"
                    label={tr('settings.nowledgePlugin.serverUrl')}
                    value={nowledgeUrl()}
                    placeholder="http://127.0.0.1:14242"
                    readonly={nowledgeBusy()}
                    onChange={(v) => nowledgeUrl.set(v)}
                  />

                  <Input
                    testID="nowledge-api-key-input"
                    label={tr('settings.nowledgePlugin.apiKey')}
                    description={tr('settings.nowledgePlugin.keyHint')}
                    masked
                    value={nowledgeApiKey()}
                    placeholder={
                      nowledgeState()?.connection?.hasApiKey
                        ? tr('settings.nowledgePlugin.savedKey')
                        : tr('settings.nowledgePlugin.enterKey')
                    }
                    readonly={nowledgeBusy()}
                    onChange={(v) => nowledgeApiKey.set(v)}
                  />

                  <If when={Boolean(nowledgeState()?.connection)}>
                    <Text class="text-xs text-muted-foreground">
                      {tr('settings.nowledgePlugin.savedConnection', {
                        url: nowledgeState()!.connection!.baseUrl
                      })}
                    </Text>
                  </If>

                  <If when={nowledgeMsg()}>{(msg) => <Badge label={msg()} variant="success" />}</If>

                  <View class="flex-row items-center justify-between gap-2 pt-1">
                    <View>
                      <If when={Boolean(nowledgeState()?.connection)}>
                        <Button
                          testID="nowledge-clear-btn"
                          variant="outline"
                          size="sm"
                          disabled={nowledgeBusy()}
                          label={tr('settings.nowledgePlugin.clearConnections')}
                          onPress={() => nowledgeClearOpen.set(true)}
                        />
                      </If>
                    </View>
                    <Button
                      testID="nowledge-save-btn"
                      variant="primary"
                      size="sm"
                      loading={nowledgeBusy()}
                      disabled={!nowledgeUrl().trim()}
                      label={
                        nowledgeBusy()
                          ? tr('settings.nowledgePlugin.verifying')
                          : tr('settings.nowledgePlugin.verifySave')
                      }
                      onPress={() => void saveNowledgeConnection()}
                    />
                  </View>
                </View>
              </If>
            </SectionCard>
          </If>

          {/* Memcode HTTP MCP + OAuth card */}
          <If when={isMemcode()}>
            <SectionCard
              title="Memcode"
              description={`${memcodeState().baseUrl} · ${tr('settings.mcp.httpServer')}`}
              action={
                <StatusPill
                  status={
                    memcodeState().auth.authenticated
                      ? 'connected'
                      : memcodeState().auth.state === 'error'
                        ? 'error'
                        : 'idle'
                  }
                  label={
                    memcodeState().auth.authenticated
                      ? tr('settings.mcp.enterpriseProfiles.status.authenticated')
                      : memcodeState().auth.state === 'authenticating'
                        ? tr('settings.mcp.enterpriseProfiles.status.authenticating')
                        : tr('settings.mcp.enterpriseProfiles.status.signed_out')
                  }
                />
              }
            >
              <If when={Boolean(memcodeState().auth.error)}>
                <InlineError message={memcodeState().auth.error!} />
              </If>

              <View class="flex-row items-center gap-2 flex-wrap">
                <If when={!memcodeState().auth.authenticated}>
                  <Button
                    testID="memcode-signin-btn"
                    variant="primary"
                    size="sm"
                    icon="key"
                    loading={memcodeBusy()}
                    label={tr('settings.mcp.enterpriseProfiles.signIn')}
                    onPress={() => void startMemcodeAuth()}
                  />
                </If>
                <If when={memcodeState().auth.authenticated}>
                  <Button
                    testID="memcode-signout-btn"
                    variant="outline"
                    size="sm"
                    icon="log-out"
                    loading={memcodeBusy()}
                    label={tr('settings.mcp.enterpriseProfiles.signOut')}
                    onPress={() => void logoutMemcode()}
                  />
                </If>
              </View>

              <If when={memcodeCallbackOpen()}>
                <View class="rounded-lg border border-border bg-background p-3 gap-2">
                  <Text class="text-xs font-medium text-foreground">
                    {tr('settings.mcp.authCallbackTitle')}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {tr('settings.mcp.authCallbackDescription')}
                  </Text>
                  <Input
                    testID="memcode-callback-url-input"
                    value={memcodeCallbackUrl()}
                    placeholder={tr('settings.mcp.authCallbackPlaceholder')}
                    onChange={(v) => memcodeCallbackUrl.set(v)}
                  />
                  <View class="flex-row justify-end gap-2">
                    <Button
                      variant="ghost"
                      size="sm"
                      label={tr('common.cancel')}
                      onPress={() => {
                        memcodeAwaitingAuth = false
                        memcodeDeferredAuthSuccessGeneration = null
                        memcodeCallbackUrl.set('')
                        memcodeCallbackOpen.set(false)
                      }}
                    />
                    <Button
                      variant="primary"
                      size="sm"
                      loading={memcodeBusy()}
                      disabled={!memcodeCallbackUrl().trim()}
                      label={tr('settings.mcp.completeAuthentication')}
                      onPress={() => void completeMemcodeAuth()}
                    />
                  </View>
                </View>
              </If>
            </SectionCard>
          </If>

          {/* Bundled Plugin MCP Servers: Read-only name/status + Enable/Disable toggle ONLY */}
          <If when={Boolean(detail()?.mcpServers?.length)}>
            <SectionCard title={tr('routes.settings-mcp')}>
              <View class="gap-2">
                <Each of={detail()?.mcpServers ?? []}>
                  {(srv) => (
                    <View
                      testID={`plugin-mcp-row-${srv().serverId}`}
                      class="rounded-lg border border-border/70 bg-background px-3 py-2.5 flex-row items-center justify-between gap-3"
                    >
                      <View class="flex-row items-center gap-2.5 flex-1 min-w-0">
                        <Icon name="server" size={14} color={token('muted-foreground')} />
                        <View class="flex-1 min-w-0 gap-0.5">
                          <Text class="text-xs font-medium text-foreground truncate">
                            {srv().serverId}
                          </Text>
                          <If when={Boolean(srv().lastError)}>
                            <Text class="text-xs text-destructive">{srv().lastError}</Text>
                          </If>
                        </View>
                      </View>
                      <View class="flex-row items-center gap-2.5 shrink-0">
                        <StatusPill
                          status={
                            srv().running
                              ? 'connected'
                              : srv().lastError || srv().lifecycleState === 'error'
                                ? 'error'
                                : 'idle'
                          }
                          label={formatMcpServerStateLabel(srv(), isComputerUse())}
                        />
                        <Switch
                          testID={`plugin-mcp-switch-${srv().serverId}`}
                          checked={Boolean(srv().enabled)}
                          disabled={
                            !detail()?.enabled ||
                            togglingPlugin() ||
                            togglingServerId() === srv().serverId
                          }
                          onChange={(v) => void toggleBundledMcpServer(srv().serverId, v)}
                        />
                      </View>
                    </View>
                  )}
                </Each>
              </View>
            </SectionCard>
          </If>

          {/* User plugin dedicated sections */}
          <If when={detail()?.userPlugin}>
            {(userPlugin) => (
              <View class="gap-4">
                <View class="flex-row items-center gap-2 flex-wrap">
                  <Button
                    variant="outline"
                    size="sm"
                    icon="refresh-cw"
                    disabled={pending()}
                    label={tr('common.browser.reload')}
                    onPress={() => void reloadUserPlugin()}
                  />
                  <Button
                    variant="outline"
                    size="sm"
                    icon="download"
                    disabled={pending()}
                    label={tr('settings.userPlugins.update')}
                    onPress={() => updateDialogOpen.set(true)}
                  />
                  <Button
                    testID="plugin-uninstall-btn"
                    variant="destructive"
                    size="sm"
                    icon="trash-2"
                    disabled={pending()}
                    label={tr('settings.userPlugins.uninstall')}
                    onPress={() => uninstallConfirmOpen.set(true)}
                  />
                </View>

                <SectionCard title={tr('settings.userPlugins.source')}>
                  <Text class="text-xs font-mono text-muted-foreground">
                    {(() => {
                      const src = userPlugin().source
                      return src.kind === 'git' ? src.url : src.path
                    })()}
                  </Text>
                  <If when={Boolean(userPlugin().package.description)}>
                    <Text class="text-xs text-muted-foreground">
                      {userPlugin().package.description}
                    </Text>
                  </If>
                  <View class="pt-1 border-t border-border/60 gap-1.5">
                    <BaseButton
                      onPress={() => techDetailsOpen.update((v) => !v)}
                      class="flex-row items-center gap-1 self-start py-0.5"
                    >
                      <Icon
                        name={techDetailsOpen() ? 'chevron-down' : 'chevron-right'}
                        size={13}
                        color={token('muted-foreground')}
                      />
                      <Text class="text-xs text-muted-foreground">
                        {tr('settings.userPlugins.technicalDetails')}
                      </Text>
                    </BaseButton>
                    <If when={techDetailsOpen()}>
                      <View class="rounded-md bg-muted/40 border border-border/60 p-2.5 gap-1">
                        <Text class="text-xs font-mono text-muted-foreground">
                          {`ID: ${detail()!.id}`}
                        </Text>
                        <Text class="text-xs font-mono text-muted-foreground">
                          {`SHA-256: ${userPlugin().digest}`}
                        </Text>
                      </View>
                    </If>
                  </View>
                </SectionCard>

                <If when={userPlugin().package.skills.length > 0}>
                  <SectionCard
                    title={`${tr('routes.plugins-skills')} · ${
                      userPlugin().selection.skills
                        ? tr('settings.userPlugins.selected')
                        : tr('settings.userPlugins.notSelected')
                    }`}
                  >
                    <View class="flex-row flex-wrap gap-1.5">
                      <Each of={userPlugin().package.skills}>
                        {(sk) => <Badge label={sk().name} variant="outline" />}
                      </Each>
                    </View>
                  </SectionCard>
                </If>

                <If when={userPlugin().package.mcpServers.length > 0}>
                  <SectionCard
                    title={`MCP · ${
                      userPlugin().selection.mcp
                        ? tr('settings.userPlugins.selected')
                        : tr('settings.userPlugins.notSelected')
                    }`}
                    description={tr('settings.userPlugins.mcpSetupDescription')}
                  >
                    <Each of={userPlugin().package.mcpServers}>
                      {(server) => {
                        const serverName = () => server().name
                        const missingVars = () =>
                          userPlugin().setup[serverName()] ??
                          userPlugin().setup[`${detail()!.id}.${serverName()}`] ??
                          []
                        return (
                          <View class="rounded-lg border border-border/70 bg-background p-3 gap-2">
                            <View class="flex-row items-center justify-between gap-2">
                              <Text class="text-xs font-semibold text-foreground">
                                {`${serverName()} · ${server().type}`}
                              </Text>
                              <Badge
                                label={
                                  missingVars().length === 0
                                    ? tr('settings.data.providerImport.badges.configured')
                                    : tr('settings.plugins.freefallPermissions.states.missing')
                                }
                                variant={missingVars().length === 0 ? 'success' : 'warning'}
                              />
                            </View>

                            <If when={server().requiredVariables.length > 0}>
                              <View class="gap-2 pt-1">
                                <Each of={server().requiredVariables}>
                                  {(varName) => {
                                    const fieldKey = () => `${serverName()}:${varName()}`
                                    const isConfigured = () => !missingVars().includes(varName())
                                    return (
                                      <View class="gap-1">
                                        <View class="flex-row items-center justify-between">
                                          <Text class="text-xs font-medium text-foreground">
                                            {varName()}
                                          </Text>
                                          <Badge
                                            label={
                                              isConfigured()
                                                ? tr(
                                                    'settings.data.providerImport.badges.configured'
                                                  )
                                                : tr(
                                                    'settings.plugins.freefallPermissions.states.missing'
                                                  )
                                            }
                                            variant={isConfigured() ? 'success' : 'outline'}
                                          />
                                        </View>
                                        <Input
                                          testID={`plugin-mcp-var-${varName()}`}
                                          masked
                                          value={varDrafts()[fieldKey()] ?? ''}
                                          placeholder={
                                            isConfigured()
                                              ? '••••••••'
                                              : tr('settings.userPlugins.requiredVariables')
                                          }
                                          readonly={pending() || !detail()?.enabled}
                                          onChange={(v) => setDraftValue(fieldKey(), v)}
                                        />
                                      </View>
                                    )
                                  }}
                                </Each>
                                <View class="flex-row justify-end">
                                  <Button
                                    testID={`plugin-mcp-save-${serverName()}`}
                                    variant="primary"
                                    size="sm"
                                    label={tr('settings.userPlugins.saveMcp')}
                                    loading={pending()}
                                    disabled={pending() || !detail()?.enabled}
                                    onPress={() =>
                                      void saveMcpVariables(
                                        detail()!.id,
                                        serverName(),
                                        server().requiredVariables
                                      )
                                    }
                                  />
                                </View>
                              </View>
                            </If>
                          </View>
                        )
                      }}
                    </Each>
                  </SectionCard>
                </If>

                <If when={userPlugin().package.hooks.length > 0}>
                  <SectionCard
                    title={`${tr('settings.userPlugins.hooks')} · ${
                      userPlugin().selection.hooks
                        ? tr('settings.userPlugins.reviewed')
                        : tr('settings.userPlugins.notSelected')
                    }`}
                    description={tr('settings.userPlugins.sharedData')}
                  >
                    <If when={!userPlugin().selection.hooks}>
                      <Text class="text-xs text-muted-foreground">
                        {tr('settings.userPlugins.hooksNotEnabled')}
                      </Text>
                    </If>
                    <If when={userPlugin().diagnostics.length === 0}>
                      <Text class="text-xs text-muted-foreground">
                        {tr('settings.userPlugins.noInvocations')}
                      </Text>
                    </If>
                    <Each of={userPlugin().diagnostics}>
                      {(diag) => (
                        <View class="flex-row items-center justify-between gap-2 border-t border-border/60 pt-2">
                          <View class="flex-1 min-w-0">
                            <Text class="text-xs font-medium text-foreground">
                              {`${diag().event} · ${tr(`settings.userPlugins.hookStatus.${diag().status}`)}`}
                            </Text>
                            <If when={Boolean(diag().message)}>
                              <Text class="text-xs text-muted-foreground">{diag().message}</Text>
                            </If>
                          </View>
                          <If
                            when={
                              Boolean(detail()?.enabled) &&
                              (diag().status === 'failed' || diag().status === 'uncertain')
                            }
                          >
                            <Button
                              variant="outline"
                              size="sm"
                              label={tr('settings.userPlugins.retryHook')}
                              disabled={pending()}
                              onPress={() => void retryHookInvocation(diag().invocationId)}
                            />
                          </If>
                        </View>
                      )}
                    </Each>
                  </SectionCard>
                </If>
              </View>
            )}
          </If>
        </View>
      </Scroll>

      <UserPluginInstallDialog
        open={updateDialogOpen()}
        onClose={() => updateDialogOpen.set(false)}
        onInstalled={() => {
          void loadPluginDetail(props.pluginId)
          props.onChanged?.()
        }}
      />

      <ConfirmDialog
        open={uninstallConfirmOpen()}
        title={`${tr('settings.userPlugins.uninstall')} ${detail()?.name ?? ''}`}
        description={tr('settings.userPlugins.uninstallDescription')}
        confirmLabel={tr('settings.userPlugins.uninstall')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={pending()}
        onConfirm={() => void confirmUninstall()}
        onCancel={() => {
          if (!pending()) uninstallConfirmOpen.set(false)
        }}
      />

      <ConfirmDialog
        open={nowledgeClearOpen()}
        title={tr('settings.nowledgePlugin.clearConnections')}
        description={tr('settings.nowledgePlugin.clearConfirm')}
        confirmLabel={tr('common.confirm')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={nowledgeBusy()}
        onConfirm={() => void clearNowledgeConnections()}
        onCancel={() => {
          if (!nowledgeBusy()) nowledgeClearOpen.set(false)
        }}
      />
    </View>
  )
}

/**
 * Compatibility dialog wrapper kept for any external callers importing `PluginSettingsDialog`.
 */
export function PluginSettingsDialog(props: PluginSettingsDialogProps) {
  return (
    <Dialog
      open={props.open}
      testID="plugin-settings-dialog"
      title={props.pluginName || props.pluginId || tr('routes.plugins')}
      width={680}
      onClose={props.onClose}
    >
      <If when={Boolean(props.pluginId)}>
        <View style={{ height: 480 }}>
          <PluginDetailView
            pluginId={props.pluginId!}
            pluginName={props.pluginName}
            onBack={props.onClose}
            onChanged={props.onChanged}
          />
        </View>
      </If>
    </Dialog>
  )
}

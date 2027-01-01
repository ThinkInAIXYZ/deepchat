import { effect, Scroll, signal, Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { ModelType } from '@shared/model'
import {
  DEFAULT_MODEL_CONTEXT_LENGTH,
  DEFAULT_MODEL_MAX_TOKENS,
  resolveModelTokenLimits
} from '@shared/modelConfigDefaults'
import {
  PROVIDER_IMPORT_CUSTOM_API_TYPES,
  type ProviderImportApplyResult,
  type ProviderImportCustomApiType,
  type ProviderImportProviderPreview,
  type ProviderImportScanResult,
  type ProviderImportSelection,
  type ProviderImportSourceId
} from '@shared/providerImport'
import type { KeyStatus, ModelConfig } from '@shared/types/provider'
import {
  coreStatus,
  createModelClient,
  createProviderClient,
  offlinePreviewMode
} from '../../../api'
import {
  availableModels,
  catalogLoaded,
  catalogLoading,
  llmProviders,
  loadModelCatalog,
  providerSummaries,
  selectedModelId,
  selectedProviderId,
  selectModel,
  type ModelSummary,
  type ProviderSummaryItem
} from '../../../stores/modelCatalogStore'
import {
  Badge,
  Button,
  Checkbox,
  ConfirmDialog,
  Dialog,
  InlineError,
  Input,
  ProviderIcon,
  pushToast,
  Select,
  Skeleton,
  StatusPill,
  Switch,
  TextArea,
  tr
} from '../../../ui'
import {
  markSettingsDirty,
  requestSettingsLeaveAction,
  SettingsFieldRow,
  SettingsSectionCard
} from '../components/SettingsPrimitives'
import { SpecializedProviderForms } from '../providers/SpecializedProviderForms'

interface ProviderModelRow {
  id: string
  name: string
  enabled: boolean
  isCustom?: boolean
  reasoning?: boolean
  vision?: boolean
  functionCall?: boolean
  contextLength?: number
  maxTokens?: number
  type?: ModelType
}

const MODEL_TYPE_OPTIONS: Array<{ value: ModelType; titleKey: string }> = [
  { value: ModelType.Chat, titleKey: 'settings.model.modelConfig.type.options.chat' },
  { value: ModelType.Embedding, titleKey: 'settings.model.modelConfig.type.options.embedding' },
  { value: ModelType.Rerank, titleKey: 'settings.model.modelConfig.type.options.rerank' },
  {
    value: ModelType.ImageGeneration,
    titleKey: 'settings.model.modelConfig.type.options.imageGeneration'
  },
  {
    value: ModelType.VideoGeneration,
    titleKey: 'settings.model.modelConfig.type.options.videoGeneration'
  },
  { value: ModelType.Judgment, titleKey: 'settings.model.modelConfig.type.options.judgment' }
]

const CUSTOM_IMPORT_API_TYPE_LABELS: Record<ProviderImportCustomApiType, string> = {
  'openai-completions': 'settings.data.providerImport.apiTypes.openaiCompletions',
  openai: 'settings.data.providerImport.apiTypes.openai',
  'openai-responses': 'settings.data.providerImport.apiTypes.openaiResponses',
  anthropic: 'settings.data.providerImport.apiTypes.anthropic',
  gemini: 'settings.data.providerImport.apiTypes.gemini',
  ollama: 'settings.data.providerImport.apiTypes.ollama',
  mistral: 'settings.data.providerImport.apiTypes.mistral',
  jev: 'settings.data.providerImport.apiTypes.jev',
  'workers-ai': 'settings.data.providerImport.apiTypes.workersAi'
}

function toCustomImportApiType(value: string): ProviderImportCustomApiType {
  if (PROVIDER_IMPORT_CUSTOM_API_TYPES.includes(value as ProviderImportCustomApiType)) {
    return value as ProviderImportCustomApiType
  }
  return 'openai-completions'
}

const LOOPBACK_HOSTS = new Set(['localhost', '127.0.0.1', '[::1]', '::1'])
const KEYLESS_LOCAL_PROVIDERS = new Set([
  'ollama',
  'lmstudio',
  'dory2-metal',
  'rapid-mlx',
  'openllm',
  'magpie'
])

export function isKeylessLocalProvider(
  providerId?: string | null,
  baseUrl?: string | null
): boolean {
  const id = providerId?.trim().toLowerCase() ?? ''
  if (!KEYLESS_LOCAL_PROVIDERS.has(id)) return false
  const trimmedUrl = baseUrl?.trim() ?? ''
  if (!trimmedUrl) return false
  try {
    const url = new URL(trimmedUrl)
    return url.protocol === 'http:' && LOOPBACK_HOSTS.has(url.hostname.toLowerCase())
  } catch {
    return false
  }
}

function maskKeyForSummary(rawKey: string | undefined): string {
  const trimmed = rawKey?.trim() ?? ''
  if (!trimmed) return ''
  return trimmed.length > 8 ? `••••••••${trimmed.slice(-4)}` : '••••••••'
}

function isTokenDanceGateway(baseUrl?: string | null): boolean {
  const base = baseUrl?.trim() ?? ''
  return !base || base.replace(/\/+$/, '') === 'https://tokendance.space/gateway/v1'
}

export function ProvidersPage() {
  const selectedId = signal<string>(llmProviders()[0]?.id ?? '')
  const providerSearch = signal('')
  const modelSearch = signal('')

  // Connection draft fields
  const baseUrlDraft = signal('')
  const apiKeyInput = signal('') // One-way masked write input; NEVER reads back raw API key!
  const hasStoredApiKey = signal(false)
  const maskedStoredKey = signal('')
  const keyStatus = signal<KeyStatus | null>(null)
  const officialTokenDance = signal(false)
  const isCustomProvider = signal(false)
  const customHeadersJson = signal('{}')
  const rateLimitEnabled = signal(false)
  const rateLimitQps = signal('5')
  const providerModels = signal<ProviderModelRow[]>([])
  const detailLoading = signal(false)
  const saving = signal(false)
  const removingKey = signal(false)
  const removeKeyConfirmOpen = signal(false)
  const deleteProviderConfirmOpen = signal(false)
  const deletingProvider = signal(false)
  const refreshingModels = signal(false)
  const testing = signal(false)
  const testResult = signal<string | null>(null)
  const reordering = signal(false)

  // Add Custom Provider dialog (H07)
  const addProviderOpen = signal(false)
  const newProviderName = signal('')
  const newProviderType = signal('openai-compatible')
  const newProviderUrl = signal('https://api.openai.com/v1')
  const addingProvider = signal(false)
  const addProviderError = signal<string | null>(null)

  // Add / Edit Custom Model dialog (H08)
  const addModelOpen = signal(false)
  const editingModelOriginalId = signal<string | null>(null)
  const newModelId = signal('')
  const newModelName = signal('')
  const newModelType = signal<ModelType>(ModelType.Chat)
  const newModelContextLength = signal(String(DEFAULT_MODEL_CONTEXT_LENGTH))
  const newModelMaxTokens = signal(String(DEFAULT_MODEL_MAX_TOKENS))
  const newModelVision = signal(false)
  const newModelFunctionCall = signal(true)
  const newModelReasoning = signal(false)
  const newModelSpeechRecognition = signal(false)
  const editingCatalogModel = signal(false)
  let editingConfig: ModelConfig | null = null
  const savingModel = signal(false)
  const modelFormError = signal<string | null>(null)

  // Multi-step Provider Import dialog (H01)
  const importDialogOpen = signal(false)
  const importStep = signal<'scan' | 'providers' | 'applying' | 'done'>('scan')
  const importScanning = signal(false)
  const importScanError = signal<string | null>(null)
  const importApplyError = signal<string | null>(null)
  const importScanResult = signal<ProviderImportScanResult | null>(null)
  const importSelectedSources = signal<ProviderImportSourceId[]>([])
  const importCurrentSourceIdx = signal(0)
  const importSelectedBySource = signal<Record<string, string[]>>({})
  const importCustomApiTypes = signal<Record<string, ProviderImportCustomApiType>>({})
  const importApplyResult = signal<ProviderImportApplyResult | null>(null)

  let connectionRequestSeq = 0
  let modelRequestSeq = 0
  const initializedProviderId = signal<string | null>(null)
  let detailProviderId = ''
  let draftEdits: Partial<Record<'apiKey' | 'baseUrl' | 'headers' | 'rateLimit' | 'qps', true>> = {}

  const markDraftEdited = (field: keyof typeof draftEdits) => {
    draftEdits = { ...draftEdits, [field]: true }
    markSettingsDirty(true)
  }

  const activeProvider = (): ProviderSummaryItem | null =>
    llmProviders().find((p) => p.id === selectedId()) ?? llmProviders()[0] ?? null

  const isActiveKeylessLocal = () => isKeylessLocalProvider(activeProvider()?.id, baseUrlDraft())

  const filteredProviders = () => {
    const q = providerSearch().trim().toLowerCase()
    const list = llmProviders()
    if (!q) return list
    return list.filter(
      (p) =>
        p.name.toLowerCase().includes(q) ||
        p.id.toLowerCase().includes(q) ||
        p.apiType.toLowerCase().includes(q)
    )
  }

  const filteredModels = () => {
    const q = modelSearch().trim().toLowerCase()
    const list = providerModels()
    if (!q) return list
    return list.filter((m) => m.name.toLowerCase().includes(q) || m.id.toLowerCase().includes(q))
  }

  const hydrateProviderModels = async (provider: ProviderSummaryItem) => {
    const seq = ++modelRequestSeq
    const fallbackModels: ProviderModelRow[] = provider.models.map((m) => ({
      id: m.id,
      name: m.name,
      enabled: true,
      reasoning: m.reasoning,
      vision: m.vision,
      functionCall: m.functionCall
    }))

    if (coreStatus().state !== 'ready') {
      providerModels.set(fallbackModels)
      detailLoading.set(false)
      return
    }
    detailLoading.set(true)
    try {
      const catalog = await createModelClient().getProviderCatalog(provider.id)
      if (seq !== modelRequestSeq || activeProvider()?.id !== provider.id) return
      const baseModels =
        catalog.providerModels.length > 0 ? catalog.providerModels : catalog.dbProviderModels
      const customIds = new Set(catalog.customModels.map((m) => m.id))
      const models = [...baseModels.filter((m) => !customIds.has(m.id)), ...catalog.customModels]
      if (models.length > 0) {
        providerModels.set(
          models.map((m) => ({
            id: m.id,
            name: m.name || m.id,
            enabled: m.enabled !== false,
            isCustom: Boolean(m.isCustom) || customIds.has(m.id),
            reasoning: Boolean(m.reasoning),
            vision: Boolean(m.vision),
            functionCall: Boolean(m.functionCall),
            contextLength: m.contextLength,
            maxTokens: m.maxTokens,
            type: m.type as ModelType | undefined
          }))
        )
      } else {
        providerModels.set(fallbackModels)
      }
    } catch {
      if (seq === modelRequestSeq && activeProvider()?.id === provider.id) {
        providerModels.set(fallbackModels)
      }
    } finally {
      if (seq === modelRequestSeq) detailLoading.set(false)
    }
  }

  const hydrateProviderConnection = async (
    provider: ProviderSummaryItem,
    credentialsOnly = false
  ) => {
    const seq = ++connectionRequestSeq
    keyStatus.set(null)
    if (coreStatus().state !== 'ready') {
      officialTokenDance.set(false)
      if (offlinePreviewMode()) initializedProviderId.set(provider.id)
      return
    }
    const allProviders = await createProviderClient()
      .getProviders()
      .catch(() => null)
    if (!allProviders || seq !== connectionRequestSeq || activeProvider()?.id !== provider.id)
      return
    const detail = allProviders.find((p) => p.id === provider.id)
    if (detail) {
      // Returning during a save can make its refresh the first read for this selection.
      if (!credentialsOnly || initializedProviderId() !== provider.id) {
        if (!draftEdits.baseUrl) baseUrlDraft.set(detail.baseUrl ?? '')
        if (!draftEdits.rateLimit) rateLimitEnabled.set(Boolean(detail.rateLimit?.enabled))
        if (!draftEdits.qps) rateLimitQps.set(String(detail.rateLimit?.qpsLimit ?? 5))
        if (!draftEdits.headers)
          customHeadersJson.set(JSON.stringify(detail.customHeaders ?? {}, null, 2))
        initializedProviderId.set(provider.id)
      }
      hasStoredApiKey.set(Boolean(detail.apiKey?.trim()))
      maskedStoredKey.set(maskKeyForSummary(detail.apiKey))
      officialTokenDance.set(
        provider.id === 'tokendance' &&
          detail.apiType === 'openai-completions' &&
          !detail.custom &&
          isTokenDanceGateway(detail.baseUrl)
      )
      if ((provider.id === 'aiapi-network' || officialTokenDance()) && hasStoredApiKey()) {
        void createProviderClient()
          .getKeyStatus(provider.id)
          .then((status) => {
            if (seq === connectionRequestSeq && activeProvider()?.id === provider.id) {
              keyStatus.set(status)
            }
          })
          .catch(() => {})
      }
      isCustomProvider.set(Boolean(detail.custom))
    } else {
      initializedProviderId.set(null)
      officialTokenDance.set(false)
      hasStoredApiKey.set(false)
      maskedStoredKey.set('')
      isCustomProvider.set(provider.id.startsWith('custom-'))
    }
  }

  const resetProviderDetail = (providerId: string) => {
    detailProviderId = providerId
    initializedProviderId.set(null)
    providerModels.set([])
    apiKeyInput.set('')
    baseUrlDraft.set('')
    customHeadersJson.set('{}')
    rateLimitEnabled.set(false)
    rateLimitQps.set('5')
    draftEdits = {}
    hasStoredApiKey.set(false)
    maskedStoredKey.set('')
    officialTokenDance.set(false)
    isCustomProvider.set(providerId.startsWith('custom-'))
  }

  const hydrateProviderDetail = async (provider: ProviderSummaryItem) => {
    if (activeProvider()?.id !== provider.id) return
    if (detailProviderId !== provider.id) resetProviderDetail(provider.id)
    await Promise.all([hydrateProviderConnection(provider), hydrateProviderModels(provider)])
  }

  effect(() => {
    const provider = activeProvider()
    const ready = coreStatus().state === 'ready'
    if (!provider) return
    void ready
    queueMicrotask(() => void hydrateProviderDetail(provider))
  })

  const selectProviderRow = (providerId: string) => {
    if (providerId === activeProvider()?.id) return
    requestSettingsLeaveAction(() => {
      resetProviderDetail(providerId)
      selectedId.set(providerId)
      testResult.set(null)
      modelSearch.set('')
    })
  }

  // H12: Always refresh model catalog when toggling provider enabled state & clear stale selection
  const toggleProviderEnabled = async (provider: ProviderSummaryItem, enabled: boolean) => {
    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: tr('common.error.requestFailed'),
        tone: 'error'
      })
      return
    }
    const prevEnable = provider.enable
    providerSummaries.update((list) =>
      list.map((p) => (p.id === provider.id ? { ...p, enable: enabled } : p))
    )
    if (coreStatus().state === 'ready') {
      try {
        await createProviderClient().updateProviderAtomic(provider.id, { enable: enabled })
        await loadModelCatalog()
        // Ensure disabled provider's model cannot remain selected if no replacement exists
        if (!enabled && selectedProviderId() === provider.id) {
          const valid = availableModels().find(
            (m) => m.providerId === selectedProviderId() && m.id === selectedModelId()
          )
          if (!valid) {
            const fallback = availableModels()[0]
            if (fallback) selectModel(fallback.providerId, fallback.id, false)
            else selectModel('', '', false)
          }
        }
        const current = activeProvider()
        if (current && current.id === provider.id) {
          void hydrateProviderDetail(current)
        }
      } catch (err) {
        providerSummaries.update((list) =>
          list.map((p) => (p.id === provider.id ? { ...p, enable: prevEnable } : p))
        )
        pushToast({
          title: tr('common.error.operationFailed'),
          description: err instanceof Error ? err.message : String(err),
          tone: 'error'
        })
      }
    } else if (!enabled && selectedProviderId() === provider.id) {
      const fallback = availableModels()[0]
      if (fallback) selectModel(fallback.providerId, fallback.id, false)
      else selectModel('', '', false)
    }
  }

  const toggleModelEnabled = async (model: ProviderModelRow, enabled: boolean) => {
    const provider = activeProvider()
    if (!provider || provider.id !== detailProviderId || !providerModels().includes(model)) return
    const seq = modelRequestSeq
    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: tr('common.error.requestFailed'),
        tone: 'error'
      })
      return
    }
    const prev = model.enabled
    providerModels.update((list) => list.map((m) => (m.id === model.id ? { ...m, enabled } : m)))
    if (coreStatus().state === 'ready') {
      try {
        await createModelClient().updateModelStatus(provider.id, model.id, enabled)
        await loadModelCatalog()
      } catch (err) {
        if (seq !== modelRequestSeq || activeProvider()?.id !== provider.id) return
        providerModels.update((list) =>
          list.map((m) => (m.id === model.id ? { ...m, enabled: prev } : m))
        )
        pushToast({
          title: tr('common.error.operationFailed'),
          description: err instanceof Error ? err.message : String(err),
          tone: 'error'
        })
      }
    }
  }

  const handleRefreshModels = async () => {
    const provider = activeProvider()
    if (!provider || coreStatus().state !== 'ready') return
    refreshingModels.set(true)
    try {
      await createProviderClient().refreshModels(provider.id)
      await hydrateProviderDetail(provider)
      await loadModelCatalog()
    } catch (err) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      refreshingModels.set(false)
    }
  }

  // H03 + H04: Reorder strictly by provider ID (never filtered index), persist via reorderProvidersAtomic, rollback on failure
  const moveProvider = async (providerId: string, delta: -1 | 1) => {
    if (reordering() || providerSearch().trim().length > 0) return
    const prevList = providerSummaries()
    const index = prevList.findIndex((p) => p.id === providerId)
    if (index < 0) return
    const target = index + delta
    if (target < 0 || target >= prevList.length) return

    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: tr('common.error.requestFailed'),
        tone: 'error'
      })
      return
    }

    const nextList = [...prevList]
    const [moved] = nextList.splice(index, 1)
    nextList.splice(target, 0, moved)
    providerSummaries.set(nextList)

    if (coreStatus().state !== 'ready') return
    reordering.set(true)
    try {
      const client = createProviderClient()
      const allProviders = await client.getProviders()
      const byId = new Map(allProviders.map((p) => [p.id, p]))
      const orderedIds = new Set(nextList.map((p) => p.id))
      const reorderedFull = [
        ...nextList
          .map((item) => byId.get(item.id))
          .filter((p): p is (typeof allProviders)[number] => Boolean(p)),
        ...allProviders.filter((p) => !orderedIds.has(p.id))
      ]
      await client.reorderProvidersAtomic(reorderedFull)
    } catch (err) {
      providerSummaries.set(prevList)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      reordering.set(false)
    }
  }

  // H06: Validate custom headers JSON & rate limit BEFORE clearing apiKeyInput; only clear after save succeeds
  const saveProviderConfig = async () => {
    const provider = activeProvider()
    if (!provider || initializedProviderId() !== provider.id || saving()) return

    let parsedHeaders: Record<string, string> | undefined
    const rawHeaders = customHeadersJson().trim()
    if (rawHeaders) {
      try {
        const parsed: unknown = JSON.parse(rawHeaders)
        if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
          throw new Error('Headers must be a JSON object')
        }
        parsedHeaders = Object.fromEntries(
          Object.entries(parsed as Record<string, unknown>).map(([k, v]) => [k, String(v ?? '')])
        )
      } catch {
        pushToast({
          title: tr('settings.provider.customHeaders.parseError'),
          tone: 'error'
        })
        return
      }
    }

    const parsedQps = Number(rateLimitQps())
    if (rateLimitEnabled() && (!Number.isFinite(parsedQps) || parsedQps <= 0)) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: 'QPS must be greater than 0',
        tone: 'error'
      })
      return
    }

    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: tr('common.error.requestFailed'),
        tone: 'error'
      })
      return
    }

    const keyToSubmit = apiKeyInput().trim()
    const submittedEdits = draftEdits
    const limitEnabled = rateLimitEnabled()
    saving.set(true)
    try {
      if (coreStatus().state === 'ready') {
        const client = createProviderClient()
        const updates: Record<string, unknown> = {}
        if (baseUrlDraft().trim()) updates.baseUrl = baseUrlDraft().trim()
        if (keyToSubmit) updates.apiKey = keyToSubmit
        if (parsedHeaders !== undefined) updates.customHeaders = parsedHeaders
        await client.updateProviderAtomic(provider.id, updates)
        await client.updateProviderRateLimit(
          provider.id,
          limitEnabled,
          Math.max(1, Number.isFinite(parsedQps) && parsedQps > 0 ? parsedQps : 5)
        )
      }
      if (activeProvider()?.id !== provider.id) return
      // Clear only the submitted key. The user may already be editing the next draft.
      if (keyToSubmit) {
        hasStoredApiKey.set(true)
        maskedStoredKey.set(maskKeyForSummary(keyToSubmit))
      }
      if (apiKeyInput().trim() === keyToSubmit) apiKeyInput.set('')
      if (submittedEdits === draftEdits) {
        draftEdits = {}
        markSettingsDirty(false)
      }
      if (provider.id === 'aiapi-network' || provider.id === 'tokendance') {
        void hydrateProviderConnection(provider, true)
      }
      pushToast({
        title: `${tr('common.saved')}: ${provider.name}`,
        tone: 'success',
        durationMs: 2200
      })
    } catch (err) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      saving.set(false)
    }
  }

  // H02: Dedicated API Key removal with confirmation
  const confirmRemoveApiKey = async () => {
    const provider = activeProvider()
    if (!provider || removingKey()) return
    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: tr('common.error.requestFailed'),
        tone: 'error'
      })
      return
    }
    removingKey.set(true)
    try {
      if (coreStatus().state === 'ready') {
        await createProviderClient().updateProviderAtomic(provider.id, { apiKey: '' })
      }
      hasStoredApiKey.set(false)
      maskedStoredKey.set('')
      apiKeyInput.set('')
      removeKeyConfirmOpen.set(false)
      pushToast({
        title: tr('settings.provider.connectionEditor.removeKey'),
        tone: 'success',
        durationMs: 2000
      })
      if (coreStatus().state === 'ready') {
        void loadModelCatalog()
      }
    } catch (err) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      removingKey.set(false)
    }
  }

  // H09: Delete custom provider (built-in providers are protected)
  const confirmDeleteProvider = async () => {
    const provider = activeProvider()
    if (!provider || !isCustomProvider() || deletingProvider()) return
    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: tr('common.error.requestFailed'),
        tone: 'error'
      })
      return
    }
    deletingProvider.set(true)
    try {
      if (coreStatus().state === 'ready') {
        const removed = await createProviderClient().removeProviderAtomic(provider.id)
        if (!removed) {
          throw new Error(tr('common.error.operationFailed'))
        }
        await loadModelCatalog()
      } else {
        providerSummaries.update((list) => list.filter((p) => p.id !== provider.id))
      }
      deleteProviderConfirmOpen.set(false)
      markSettingsDirty(false)
      apiKeyInput.set('')
      const next = llmProviders()[0]
      selectedId.set(next?.id ?? '')
      pushToast({
        title: `${tr('common.delete')}: ${provider.name}`,
        tone: 'success',
        durationMs: 2000
      })
    } catch (err) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      deletingProvider.set(false)
    }
  }

  const handleTestConnection = async () => {
    const provider = activeProvider()
    if (!provider) return
    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      testResult.set(tr('common.error.requestFailed'))
      return
    }
    testing.set(true)
    testResult.set(null)
    try {
      if (coreStatus().state === 'ready') {
        const res = await createProviderClient().testConnection({ providerId: provider.id })
        testResult.set(
          res.isOk
            ? tr('settings.data.cloudSync.testSuccessTitle')
            : (res.errorMsg ?? tr('settings.data.cloudSync.testFailedTitle'))
        )
      } else {
        testResult.set(`${provider.name} OK`)
      }
    } catch (err) {
      testResult.set(err instanceof Error ? err.message : String(err))
    } finally {
      testing.set(false)
    }
  }

  // H07: Never swallow addProviderAtomic errors or append fake entries when persistence fails
  const handleAddProvider = async () => {
    const name = newProviderName().trim()
    const baseUrl = newProviderUrl().trim()
    if (!name || addingProvider()) return
    addProviderError.set(null)

    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      addProviderError.set(tr('common.error.requestFailed'))
      return
    }

    const id = `custom-${name.toLowerCase().replace(/[^a-z0-9]+/g, '-')}-${Date.now().toString(36).slice(-3)}`
    addingProvider.set(true)
    try {
      if (coreStatus().state === 'ready') {
        const saved = await createProviderClient().addProviderAtomic({
          id,
          name,
          apiType: newProviderType(),
          apiKey: '',
          baseUrl,
          enable: true,
          custom: true
        })
        await loadModelCatalog()
        const resolvedId = saved?.id || id
        resetProviderDetail(resolvedId)
        selectedId.set(resolvedId)
        baseUrlDraft.set(saved?.baseUrl ?? baseUrl)
        isCustomProvider.set(true)
      } else {
        const created: ProviderSummaryItem = {
          id,
          name,
          apiType: newProviderType(),
          enable: true,
          models: []
        }
        providerSummaries.update((list) => [...list, created])
        resetProviderDetail(id)
        selectedId.set(id)
        baseUrlDraft.set(baseUrl)
      }
      addProviderOpen.set(false)
      newProviderName.set('')
      addProviderError.set(null)
      pushToast({ title: `${tr('common.add')}: ${name}`, tone: 'success', durationMs: 2000 })
    } catch (err) {
      const msg = err instanceof Error ? err.message : tr('common.error.operationFailed')
      addProviderError.set(msg)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      addingProvider.set(false)
    }
  }

  // H08: Open Add or Edit custom model modal with real capacity & capability parameters
  const openAddModelDialog = () => {
    editingModelOriginalId.set(null)
    editingConfig = null
    editingCatalogModel.set(false)
    newModelSpeechRecognition.set(false)
    newModelId.set('')
    newModelName.set('')
    newModelType.set(ModelType.Chat)
    newModelContextLength.set(String(DEFAULT_MODEL_CONTEXT_LENGTH))
    newModelMaxTokens.set(String(DEFAULT_MODEL_MAX_TOKENS))
    newModelVision.set(false)
    newModelFunctionCall.set(true)
    newModelReasoning.set(false)
    modelFormError.set(null)
    addModelOpen.set(true)
  }

  const openEditModelDialog = async (model: ProviderModelRow) => {
    const provider = activeProvider()
    if (!provider) return
    const initialLimits = resolveModelTokenLimits(model.contextLength, model.maxTokens)
    editingModelOriginalId.set(model.id)
    editingConfig = null
    editingCatalogModel.set(!model.isCustom)
    newModelSpeechRecognition.set(false)
    newModelId.set(model.id)
    newModelName.set(model.name)
    newModelType.set(model.type ?? ModelType.Chat)
    newModelContextLength.set(String(initialLimits.contextLength))
    newModelMaxTokens.set(String(initialLimits.maxTokens))
    newModelVision.set(Boolean(model.vision))
    newModelFunctionCall.set(model.functionCall !== false)
    newModelReasoning.set(Boolean(model.reasoning))
    modelFormError.set(null)
    if (coreStatus().state === 'ready') {
      try {
        const cfg = await createModelClient().getModelConfig(model.id, provider.id)
        if (activeProvider()?.id !== provider.id || editingModelOriginalId() !== model.id) return
        if (cfg) {
          editingConfig = cfg as ModelConfig
          newModelSpeechRecognition.set(cfg.speechRecognition === true)
          const cfgLimits = resolveModelTokenLimits(cfg.contextLength, cfg.maxTokens)
          newModelContextLength.set(String(cfgLimits.contextLength))
          newModelMaxTokens.set(String(cfgLimits.maxTokens))
          if (cfg.type) newModelType.set(cfg.type)
          newModelVision.set(Boolean(cfg.vision))
          newModelFunctionCall.set(Boolean(cfg.functionCall))
          newModelReasoning.set(Boolean(cfg.reasoning))
        }
      } catch {
        pushToast({ title: tr('common.error.requestFailed'), tone: 'error' })
        return
      }
    }
    addModelOpen.set(true)
  }

  const handleSaveCustomModel = async () => {
    const provider = activeProvider()
    if (!provider || savingModel()) return
    const mid = newModelId().trim()
    const mname = newModelName().trim() || mid
    if (!mid) {
      modelFormError.set(tr('settings.model.form.id.label'))
      return
    }

    const ctxLen = Number(newModelContextLength().trim())
    const maxTok = Number(newModelMaxTokens().trim())
    if (!Number.isInteger(ctxLen) || ctxLen < 1) {
      modelFormError.set(tr('settings.model.modelConfig.validation.contextLengthMin'))
      return
    }
    if (ctxLen > 10_000_000) {
      modelFormError.set(tr('settings.model.modelConfig.validation.contextLengthMax'))
      return
    }
    if (!Number.isInteger(maxTok) || maxTok < 1) {
      modelFormError.set(tr('settings.model.modelConfig.validation.maxTokensMin'))
      return
    }
    if (maxTok > 1_000_000) {
      modelFormError.set(tr('settings.model.modelConfig.validation.maxTokensMax'))
      return
    }
    if (maxTok > ctxLen) {
      modelFormError.set(
        `${tr('settings.model.modelConfig.maxTokens.label')} <= ${tr('settings.model.modelConfig.contextLength.label')}`
      )
      return
    }

    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      modelFormError.set(tr('common.error.requestFailed'))
      return
    }

    const originalId = editingModelOriginalId()
    const modelMeta = {
      id: mid,
      name: mname,
      contextLength: ctxLen,
      maxTokens: maxTok,
      vision: newModelVision(),
      functionCall: newModelFunctionCall(),
      reasoning: newModelReasoning(),
      type: newModelType()
    }
    const modelConfig: ModelConfig = {
      ...editingConfig,
      speechRecognition: newModelSpeechRecognition(),
      contextLength: ctxLen,
      maxTokens: maxTok,
      vision: newModelVision(),
      functionCall: newModelFunctionCall(),
      reasoning: newModelReasoning(),
      type: newModelType(),
      isUserDefined: true
    }
    if (editingConfig?.maxTokens !== maxTok) delete modelConfig.derivedMaxTokens

    savingModel.set(true)
    modelFormError.set(null)
    try {
      if (coreStatus().state === 'ready') {
        if (editingCatalogModel()) {
          await createModelClient().setModelConfig(mid, provider.id, modelConfig)
        } else {
          await createModelClient().saveCustomModel(
            provider.id,
            originalId ?? undefined,
            modelMeta,
            modelConfig
          )
        }
        await hydrateProviderDetail(provider)
        await loadModelCatalog()
      } else {
        const modelSummary: ModelSummary = {
          id: mid,
          name: mname,
          providerId: provider.id,
          reasoning: newModelReasoning(),
          vision: newModelVision(),
          functionCall: newModelFunctionCall()
        }
        providerSummaries.update((list) =>
          list.map((p) =>
            p.id === provider.id
              ? {
                  ...p,
                  models: [
                    ...p.models.filter((m) => m.id !== (originalId ?? mid) && m.id !== mid),
                    modelSummary
                  ]
                }
              : p
          )
        )
        providerModels.update((list) => [
          ...list.filter((m) => m.id !== (originalId ?? mid) && m.id !== mid),
          {
            id: mid,
            name: mname,
            enabled: true,
            isCustom: true,
            reasoning: newModelReasoning(),
            vision: newModelVision(),
            functionCall: newModelFunctionCall(),
            contextLength: ctxLen,
            maxTokens: maxTok,
            type: newModelType()
          }
        ])
      }
      addModelOpen.set(false)
      editingModelOriginalId.set(null)
      pushToast({
        title: `${originalId ? tr('common.saved') : tr('settings.model.addModel')}: ${mname}`,
        tone: 'success'
      })
    } catch (err) {
      const msg = err instanceof Error ? err.message : tr('common.error.operationFailed')
      modelFormError.set(msg)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      savingModel.set(false)
    }
  }

  // H01: Full multi-step Provider Config Import flow
  const runImportScan = async () => {
    importStep.set('scan')
    importScanError.set(null)
    importApplyError.set(null)
    importApplyResult.set(null)
    importCurrentSourceIdx.set(0)

    if (coreStatus().state !== 'ready') {
      importScanResult.set(null)
      importScanError.set(tr('common.error.requestFailed'))
      return
    }

    importScanning.set(true)
    try {
      const res = (await createProviderClient().scanProviderImports()) as ProviderImportScanResult
      importScanResult.set(res)
      importSelectedSources.set(
        res.sources.filter((s) => s.selectable && s.defaultSelected).map((s) => s.id)
      )
      const bySource: Record<string, string[]> = {}
      const apiTypes: Record<string, ProviderImportCustomApiType> = {}
      for (const p of res.providers) {
        if (p.defaultSelected) {
          bySource[p.sourceId] = [...(bySource[p.sourceId] ?? []), p.id]
        }
        if (p.targetKind === 'custom') {
          apiTypes[p.id] = toCustomImportApiType(p.targetApiType)
        }
      }
      importSelectedBySource.set(bySource)
      importCustomApiTypes.set(apiTypes)
    } catch (err) {
      importScanResult.set(null)
      importScanError.set(err instanceof Error ? err.message : tr('common.error.operationFailed'))
    } finally {
      importScanning.set(false)
    }
  }

  const openImportDialog = () => {
    importDialogOpen.set(true)
    void runImportScan()
  }

  const orderedSelectedSourceIds = (): ProviderImportSourceId[] => {
    const res = importScanResult()
    if (!res) return []
    const sel = new Set(importSelectedSources())
    return res.sourceOrder.filter((id) => sel.has(id))
  }

  const currentImportSourceId = (): ProviderImportSourceId | null =>
    orderedSelectedSourceIds()[importCurrentSourceIdx()] ?? null

  const currentImportSource = () => {
    const id = currentImportSourceId()
    return importScanResult()?.sources.find((s) => s.id === id) ?? null
  }

  const currentImportProviders = (): ProviderImportProviderPreview[] => {
    const id = currentImportSourceId()
    if (!id) return []
    return (importScanResult()?.providers ?? []).filter((p) => p.sourceId === id)
  }

  const totalSelectedImportProviders = (): number =>
    orderedSelectedSourceIds().reduce(
      (sum, sid) => sum + (importSelectedBySource()[sid]?.length ?? 0),
      0
    )

  const toggleImportSource = (sourceId: ProviderImportSourceId, checked: boolean) => {
    importSelectedSources.update((list) => {
      const set = new Set(list)
      if (checked) set.add(sourceId)
      else set.delete(sourceId)
      return Array.from(set)
    })
  }

  const toggleImportProvider = (providerId: string, checked: boolean) => {
    const sid = currentImportSourceId()
    if (!sid) return
    importSelectedBySource.update((map) => {
      const set = new Set(map[sid] ?? [])
      if (checked) set.add(providerId)
      else set.delete(providerId)
      return { ...map, [sid]: Array.from(set) }
    })
  }

  const importConflictHint = (provider: ProviderImportProviderPreview): string | null => {
    const res = importScanResult()
    if (!res) return null
    const selectedOrder = orderedSelectedSourceIds()
    const mySourcePos = selectedOrder.indexOf(provider.sourceId)
    if (mySourcePos < 0) return null
    const isSel = (importSelectedBySource()[provider.sourceId] ?? []).includes(provider.id)
    if (!isSel) return null

    let hasEarlier = false
    let hasLater = false
    for (let i = 0; i < selectedOrder.length; i += 1) {
      if (i === mySourcePos) continue
      const otherSid = selectedOrder[i]
      const otherIds = new Set(importSelectedBySource()[otherSid] ?? [])
      const match = res.providers.some(
        (p) =>
          p.sourceId === otherSid &&
          otherIds.has(p.id) &&
          p.targetProviderId === provider.targetProviderId
      )
      if (match) {
        if (i < mySourcePos) hasEarlier = true
        else hasLater = true
      }
    }
    if (hasLater) return tr('settings.data.providerImport.conflicts.overwrittenByLater')
    if (hasEarlier) return tr('settings.data.providerImport.conflicts.overridesPrevious')
    return null
  }

  const advanceOrApplyImport = async () => {
    const sourcesOrder = orderedSelectedSourceIds()
    if (importStep() === 'scan') {
      if (sourcesOrder.length === 0) return
      importCurrentSourceIdx.set(0)
      importStep.set('providers')
      return
    }
    if (importStep() !== 'providers') return
    if (importCurrentSourceIdx() < sourcesOrder.length - 1) {
      importCurrentSourceIdx.update((i) => i + 1)
      return
    }
    const scan = importScanResult()
    if (!scan || totalSelectedImportProviders() === 0 || coreStatus().state !== 'ready') return

    importStep.set('applying')
    importApplyError.set(null)
    try {
      const selections: ProviderImportSelection[] = sourcesOrder
        .map((sourceId) => {
          const providerIds = [...(importSelectedBySource()[sourceId] ?? [])]
          const providerOptions: NonNullable<ProviderImportSelection['providerOptions']> = {}
          for (const pid of providerIds) {
            const p = scan.providers.find((item) => item.id === pid)
            if (p && p.targetKind === 'custom') {
              providerOptions[pid] = {
                targetApiType: importCustomApiTypes()[pid] ?? toCustomImportApiType(p.targetApiType)
              }
            }
          }
          return {
            sourceId,
            providerIds,
            ...(Object.keys(providerOptions).length > 0 ? { providerOptions } : {})
          }
        })
        .filter((s) => s.providerIds.length > 0)

      const applied = await createProviderClient().applyProviderImports(scan.sessionId, selections)
      importApplyResult.set(applied)
      importStep.set('done')
      await loadModelCatalog()
      const current = activeProvider()
      if (current) void hydrateProviderDetail(current)
      pushToast({
        title: tr('settings.data.providerImport.toastTitle'),
        description: tr('settings.data.providerImport.toastDescription', {
          count: applied.summary.imported
        }),
        tone: 'success'
      })
    } catch (err) {
      importApplyError.set(err instanceof Error ? err.message : tr('common.error.operationFailed'))
      importStep.set('providers')
    }
  }

  const isFilteringProviders = () => providerSearch().trim().length > 0

  return (
    <View class="flex-1 flex-row bg-background">
      <View class="w-64 border-r border-border bg-sidebar">
        <View class="p-3 border-b border-border gap-2">
          <View class="flex-row items-center justify-between">
            <Text class="text-xs font-semibold text-sidebar-foreground">
              {tr('routes.settings-provider')}
            </Text>
            <View class="flex-row gap-1">
              <Button
                testID="providers-import-btn"
                variant="ghost"
                size="icon"
                icon="download"
                accessibilityLabel={tr('settings.data.providerImport.entryButton')}
                onPress={openImportDialog}
              />
              <Button
                testID="providers-add-btn"
                variant="primary"
                size="icon"
                icon="plus"
                accessibilityLabel={tr('common.add')}
                onPress={() => {
                  addProviderError.set(null)
                  addProviderOpen.set(true)
                }}
              />
            </View>
          </View>
          <Input
            value={providerSearch()}
            placeholder={tr('settings.provider.search')}
            onChange={(v) => providerSearch.set(v)}
          />
        </View>

        <Scroll class="flex-1">
          <View class="p-2 gap-1">
            <If when={!catalogLoaded() || (catalogLoading() && llmProviders().length === 0)}>
              <View class="gap-1.5 p-1">
                <Skeleton class="h-9 rounded-lg" />
                <Skeleton class="h-9 rounded-lg" />
                <Skeleton class="h-9 rounded-lg" />
                <Skeleton class="h-9 rounded-lg" />
                <Skeleton class="h-9 rounded-lg" />
              </View>
            </If>
            <Each of={filteredProviders()}>
              {(item) => {
                const fullIndex = () => providerSummaries().findIndex((p) => p.id === item().id)
                const canMoveUp = () => !isFilteringProviders() && !reordering() && fullIndex() > 0
                const canMoveDown = () =>
                  !isFilteringProviders() &&
                  !reordering() &&
                  fullIndex() >= 0 &&
                  fullIndex() < providerSummaries().length - 1
                return (
                  <View
                    class={`flex-row items-center justify-between gap-1 px-2 py-1.5 rounded-lg ${
                      activeProvider()?.id === item().id
                        ? 'bg-sidebar-accent'
                        : 'hover:bg-sidebar-accent/60'
                    }`}
                  >
                    <BaseButton
                      testID={`provider-row-${item().id}`}
                      onPress={() => selectProviderRow(item().id)}
                      class="flex-1 min-w-0 flex-row items-center gap-2 pr-1"
                    >
                      <ProviderIcon providerId={item().id} size={16} />
                      <Text class="text-xs font-medium text-sidebar-foreground flex-1 truncate">
                        {item().name}
                      </Text>
                    </BaseButton>
                    <View class="flex-row items-center gap-0.5 shrink-0">
                      <Button
                        variant="ghost"
                        size="icon"
                        icon="chevron-up"
                        class="h-6 w-6"
                        disabled={!canMoveUp()}
                        accessibilityLabel={tr('settings.environments.actions.moveUp')}
                        onPress={() => void moveProvider(item().id, -1)}
                      />
                      <Button
                        variant="ghost"
                        size="icon"
                        icon="chevron-down"
                        class="h-6 w-6"
                        disabled={!canMoveDown()}
                        accessibilityLabel={tr('settings.environments.actions.moveDown')}
                        onPress={() => void moveProvider(item().id, 1)}
                      />
                      <Switch
                        checked={item().enable}
                        onChange={(checked) => void toggleProviderEnabled(item(), checked)}
                      />
                    </View>
                  </View>
                )
              }}
            </Each>
          </View>
        </Scroll>
      </View>

      <Scroll testID="provider-details-scroll" class="flex-1">
        <If when={!catalogLoaded() && !activeProvider()}>
          <View class="p-6 gap-4 max-w-3xl">
            <Skeleton class="h-10 w-64 rounded-lg" />
            <Skeleton class="h-44 rounded-xl" />
            <Skeleton class="h-52 rounded-xl" />
          </View>
        </If>
        <If when={activeProvider()}>
          {(provider) => (
            <View class="p-6 gap-4 max-w-3xl">
              <View class="flex-row items-center justify-between gap-3">
                <View class="flex-row items-center gap-3 flex-1 min-w-0">
                  <ProviderIcon providerId={provider().id} size={24} />
                  <View class="gap-1 flex-1 min-w-0">
                    <Text class="text-lg font-semibold text-foreground truncate">
                      {provider().name}
                    </Text>
                    <View class="flex-row items-center gap-2">
                      <Badge label={provider().apiType} variant="outline" />
                      <If when={isActiveKeylessLocal()}>
                        <Badge
                          label={tr('settings.provider.center.status.local')}
                          variant="secondary"
                        />
                      </If>
                      <StatusPill
                        status={provider().enable ? 'connected' : 'idle'}
                        label={
                          provider().enable
                            ? tr('settings.provider.enabled')
                            : tr('settings.provider.disabled')
                        }
                      />
                    </View>
                  </View>
                </View>
                <View class="flex-row items-center gap-2 shrink-0">
                  <If when={isCustomProvider()}>
                    <Button
                      testID="provider-delete-btn"
                      variant="destructive"
                      size="sm"
                      icon="trash-2"
                      label={tr('common.delete')}
                      onPress={() => deleteProviderConfirmOpen.set(true)}
                    />
                  </If>
                  <Button
                    testID="provider-test-btn"
                    variant="outline"
                    size="sm"
                    icon="zap"
                    label={
                      isActiveKeylessLocal()
                        ? tr('settings.provider.connectionEditor.test')
                        : tr('settings.provider.verifyKey')
                    }
                    loading={testing()}
                    onPress={() => void handleTestConnection()}
                  />
                  <Button
                    testID="provider-save-btn"
                    disabled={initializedProviderId() !== provider().id}
                    variant="primary"
                    size="sm"
                    icon="save"
                    label={tr('common.save')}
                    loading={saving()}
                    onPress={() => void saveProviderConfig()}
                  />
                </View>
              </View>

              <If when={testResult()}>{(msg) => <Badge label={msg()} variant="info" />}</If>

              <SettingsSectionCard title={tr('settings.model.providerSetting')}>
                <If when={hasStoredApiKey()}>
                  <View
                    testID="provider-api-key-summary"
                    class="flex-row items-center justify-between gap-2 rounded-lg border border-border/70 bg-muted/30 px-3 py-2"
                  >
                    <View class="gap-1">
                      <View class="flex-row items-center gap-2">
                        <Text class="text-xs text-muted-foreground">
                          {tr('settings.provider.connectionEditor.currentKey')}:
                        </Text>
                        <Text class="text-xs font-mono text-foreground">{maskedStoredKey()}</Text>
                      </View>
                      <If
                        when={
                          provider().id === 'tokendance' && isTokenDanceGateway(baseUrlDraft())
                            ? keyStatus()
                            : null
                        }
                      >
                        {(status) => (
                          <Text class="text-xs text-muted-foreground">
                            {tr('settings.provider.keyStatus.accountBalance')}{' '}
                            {status().limit_remaining}
                          </Text>
                        )}
                      </If>
                      <If when={provider().id === 'aiapi-network' ? keyStatus() : null}>
                        {(status) => (
                          <Text class="text-xs text-muted-foreground">
                            {tr('settings.provider.keyStatus.remaining')} {status().limit_remaining}
                            {' · '}
                            {tr('settings.provider.keyStatus.usage')} {status().usage}
                          </Text>
                        )}
                      </If>
                    </View>
                    <Button
                      testID="provider-remove-key-btn"
                      variant="ghost"
                      size="sm"
                      icon="trash-2"
                      label={tr('settings.provider.connectionEditor.removeKey')}
                      disabled={saving() || removingKey()}
                      onPress={() => removeKeyConfirmOpen.set(true)}
                    />
                  </View>
                </If>
                <Input
                  testID="provider-apikey-input"
                  label={
                    hasStoredApiKey() ? tr('settings.provider.connectionEditor.newKey') : 'API Key'
                  }
                  description={
                    hasStoredApiKey() ? tr('settings.provider.connectionEditor.keepKey') : undefined
                  }
                  masked
                  value={apiKeyInput()}
                  placeholder={tr('settings.provider.keyPlaceholder')}
                  onChange={(v) => {
                    apiKeyInput.set(v)
                    markDraftEdited('apiKey')
                  }}
                />
                <Input
                  testID="provider-url-input"
                  label="API URL"
                  value={baseUrlDraft()}
                  placeholder={tr('settings.provider.urlPlaceholder')}
                  onChange={(v) => {
                    baseUrlDraft.set(v)
                    markDraftEdited('baseUrl')
                  }}
                />
                <TextArea
                  testID="provider-headers-input"
                  label={tr('settings.provider.customHeaders.title')}
                  value={customHeadersJson()}
                  placeholder={tr('settings.provider.customHeaders.description')}
                  minHeight={64}
                  onChange={(v) => {
                    customHeadersJson.set(v)
                    markDraftEdited('headers')
                  }}
                />
                <SettingsFieldRow
                  label={tr('settings.rateLimit.title')}
                  description={tr('settings.rateLimit.description')}
                  control={
                    <View class="flex-row items-center gap-2">
                      <Switch
                        checked={rateLimitEnabled()}
                        onChange={(v) => {
                          rateLimitEnabled.set(v)
                          markDraftEdited('rateLimit')
                        }}
                      />
                      <View class="w-20">
                        <Input
                          testID="provider-qps-input"
                          value={rateLimitQps()}
                          onChange={(v) => {
                            rateLimitQps.set(v)
                            markDraftEdited('qps')
                          }}
                        />
                      </View>
                    </View>
                  }
                />
              </SettingsSectionCard>

              <SpecializedProviderForms
                providerId={provider().id}
                apiType={provider().apiType}
                showTokenDanceConnect={
                  officialTokenDance() && isTokenDanceGateway(baseUrlDraft()) && !hasStoredApiKey()
                }
                connectDisabled={Boolean(apiKeyInput().trim()) || saving() || removingKey()}
                onAuthChanged={() => void hydrateProviderDetail(provider())}
              />

              <SettingsSectionCard
                title={`${tr('settings.model.modelList')} (${providerModels().length})`}
                action={
                  <View class="flex-row items-center gap-1.5">
                    <Button
                      variant="outline"
                      size="sm"
                      icon="refresh-cw"
                      label={tr('mcp.tools.refresh')}
                      loading={refreshingModels()}
                      onPress={() => void handleRefreshModels()}
                    />
                    <Button
                      testID="provider-add-model-btn"
                      variant="outline"
                      size="sm"
                      icon="plus"
                      label={tr('settings.model.addModel')}
                      onPress={openAddModelDialog}
                    />
                  </View>
                }
              >
                <If when={providerModels().length > 6}>
                  <Input
                    value={modelSearch()}
                    placeholder={tr('settings.common.navigationSearch')}
                    onChange={(v) => modelSearch.set(v)}
                  />
                </If>
                <Scroll testID="provider-model-list" style={{ maxHeight: 340 }}>
                  <View class="gap-1">
                    <If when={detailLoading() && providerModels().length === 0}>
                      <View class="gap-1.5 py-2">
                        <Skeleton class="h-10 rounded-md" />
                        <Skeleton class="h-10 rounded-md" />
                        <Skeleton class="h-10 rounded-md" />
                      </View>
                    </If>
                    <Each of={filteredModels()}>
                      {(model) => (
                        <View class="flex-row items-center justify-between gap-2 py-1.5 border-b border-border/60">
                          <View class="gap-0.5 flex-1 min-w-0">
                            <View class="flex-row items-center gap-1.5 flex-wrap">
                              <Text class="text-xs font-medium text-foreground truncate">
                                {model().name}
                              </Text>
                              <If when={Boolean(model().reasoning)}>
                                <Badge label="Reasoning" variant="info" />
                              </If>
                              <If when={Boolean(model().vision)}>
                                <Badge label="Vision" variant="secondary" />
                              </If>
                              <If when={Boolean(model().contextLength)}>
                                <Badge
                                  label={`${Math.round((model().contextLength ?? 0) / 1000)}k ctx`}
                                  variant="outline"
                                />
                              </If>
                            </View>
                            <Text class="text-xs font-mono text-muted-foreground truncate">
                              {model().id}
                            </Text>
                          </View>
                          <View class="flex-row items-center gap-1.5 shrink-0">
                            <Button
                              testID={`provider-edit-model-${model().id}`}
                              variant="ghost"
                              size="icon"
                              icon="pencil"
                              disabled={!model().isCustom && coreStatus().state !== 'ready'}
                              accessibilityLabel={`${tr('common.edit')} ${model().id}`}
                              onPress={() => void openEditModelDialog(model())}
                            />
                            <If when={Boolean(model().isCustom)}>
                              <Button
                                variant="ghost"
                                size="icon"
                                icon="trash-2"
                                accessibilityLabel={`Remove ${model().id}`}
                                onPress={() => {
                                  const mid = model().id
                                  if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
                                    pushToast({
                                      title: tr('common.error.operationFailed'),
                                      tone: 'error'
                                    })
                                    return
                                  }
                                  const prev = providerModels()
                                  const seq = modelRequestSeq
                                  const providerId = provider().id
                                  providerModels.update((list) => list.filter((m) => m.id !== mid))
                                  if (coreStatus().state === 'ready') {
                                    void createModelClient()
                                      .removeCustomModel(providerId, mid)
                                      .then(() => void loadModelCatalog())
                                      .catch((err) => {
                                        if (
                                          seq === modelRequestSeq &&
                                          activeProvider()?.id === providerId
                                        )
                                          providerModels.set(prev)
                                        pushToast({
                                          title: tr('common.error.operationFailed'),
                                          description:
                                            err instanceof Error ? err.message : String(err),
                                          tone: 'error'
                                        })
                                      })
                                  }
                                }}
                              />
                            </If>
                            <Switch
                              testID={`provider-toggle-model-${model().id}`}
                              checked={model().enabled}
                              onChange={(v) => void toggleModelEnabled(model(), v)}
                            />
                          </View>
                        </View>
                      )}
                    </Each>
                  </View>
                </Scroll>
              </SettingsSectionCard>
            </View>
          )}
        </If>
      </Scroll>

      {/* Add Custom Provider Dialog (H07) */}
      <Dialog
        open={addProviderOpen()}
        title={tr('settings.provider.dialog.addCustomProvider.title')}
        description={tr('settings.provider.dialog.addCustomProvider.description')}
        closeOnEscape={!addingProvider()}
        closeOnBackdropPress={!addingProvider()}
        onClose={() => {
          if (!addingProvider()) addProviderOpen.set(false)
        }}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              disabled={addingProvider()}
              onPress={() => addProviderOpen.set(false)}
            />
            <Button
              testID="add-provider-confirm-btn"
              variant="primary"
              label={tr('common.add')}
              loading={addingProvider()}
              disabled={!newProviderName().trim()}
              onPress={() => void handleAddProvider()}
            />
          </>
        }
      >
        <View class="gap-3">
          <If when={addProviderError()}>{(err) => <InlineError message={err()} />}</If>
          <Input
            testID="new-provider-name-input"
            label={tr('settings.provider.dialog.addCustomProvider.name')}
            value={newProviderName()}
            placeholder={tr('settings.provider.dialog.addCustomProvider.namePlaceholder')}
            onChange={(v) => newProviderName.set(v)}
          />
          <Select
            label={tr('settings.provider.dialog.addCustomProvider.apiType')}
            value={newProviderType()}
            items={[
              { value: 'openai-compatible', title: 'OpenAI Compatible' },
              { value: 'anthropic', title: 'Anthropic Messages' },
              { value: 'gemini', title: 'Google Gemini' },
              { value: 'ollama', title: 'Ollama Local' },
              { value: 'azure', title: 'Azure OpenAI' },
              { value: 'aws-bedrock', title: 'AWS Bedrock' }
            ]}
            onChange={(v) => {
              if (v) newProviderType.set(v)
            }}
          />
          <Input
            label={tr('settings.provider.dialog.addCustomProvider.baseUrl')}
            value={newProviderUrl()}
            placeholder={tr('settings.provider.dialog.addCustomProvider.baseUrlPlaceholder')}
            onChange={(v) => newProviderUrl.set(v)}
          />
        </View>
      </Dialog>

      {/* Add / Edit Custom Model Dialog (H08) */}
      <Dialog
        open={addModelOpen()}
        title={editingModelOriginalId() ? tr('common.save') : tr('settings.model.addModel')}
        width={520}
        closeOnEscape={!savingModel()}
        closeOnBackdropPress={!savingModel()}
        onClose={() => {
          if (!savingModel()) addModelOpen.set(false)
        }}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              disabled={savingModel()}
              onPress={() => addModelOpen.set(false)}
            />
            <Button
              testID="custom-model-save-btn"
              variant="primary"
              label={editingModelOriginalId() ? tr('common.save') : tr('settings.model.addModel')}
              loading={savingModel()}
              onPress={() => void handleSaveCustomModel()}
            />
          </>
        }
      >
        <View class="gap-3">
          <If when={modelFormError()}>{(err) => <InlineError message={err()} />}</If>
          <If when={editingCatalogModel()}>
            <Text class="font-mono text-sm truncate">{newModelId()}</Text>
          </If>
          <If when={!editingCatalogModel()}>
            <Input
              testID="custom-model-id-input"
              label={tr('settings.model.form.id.label')}
              value={newModelId()}
              placeholder="gpt-5-mini"
              onChange={(v) => newModelId.set(v)}
            />
            <Input
              testID="custom-model-name-input"
              label={tr('promptSetting.name')}
              value={newModelName()}
              placeholder="GPT-5 Mini"
              onChange={(v) => newModelName.set(v)}
            />
          </If>
          <Select
            testID="custom-model-type-select"
            label={tr('settings.model.modelConfig.type.label')}
            value={newModelType()}
            items={MODEL_TYPE_OPTIONS.map((opt) => ({
              value: opt.value,
              title: tr(opt.titleKey)
            }))}
            onChange={(v) => {
              if (v) newModelType.set(v as ModelType)
            }}
          />
          <View class="flex-row gap-2">
            <Input
              testID="custom-model-context-input"
              label={tr('settings.model.modelConfig.contextLength.label')}
              value={newModelContextLength()}
              placeholder={String(DEFAULT_MODEL_CONTEXT_LENGTH)}
              class="flex-1"
              onChange={(v) => newModelContextLength.set(v)}
            />
            <Input
              testID="custom-model-max-tokens-input"
              label={tr('settings.model.modelConfig.maxTokens.label')}
              value={newModelMaxTokens()}
              placeholder={String(DEFAULT_MODEL_MAX_TOKENS)}
              class="flex-1"
              onChange={(v) => newModelMaxTokens.set(v)}
            />
          </View>
          <SettingsFieldRow
            label={tr('settings.model.modelConfig.vision.label')}
            control={<Switch checked={newModelVision()} onChange={(v) => newModelVision.set(v)} />}
          />
          <SettingsFieldRow
            label={tr('settings.model.modelConfig.functionCall.label')}
            control={
              <Switch
                checked={newModelFunctionCall()}
                onChange={(v) => newModelFunctionCall.set(v)}
              />
            }
          />
          <SettingsFieldRow
            label={tr('settings.model.modelConfig.reasoning.label')}
            control={
              <Switch checked={newModelReasoning()} onChange={(v) => newModelReasoning.set(v)} />
            }
          />
          <SettingsFieldRow
            label={tr('settings.model.modelConfig.speechRecognition.label')}
            control={
              <Switch
                testID="model-speech-recognition"
                accessibilityLabel={tr('settings.model.modelConfig.speechRecognition.label')}
                checked={newModelSpeechRecognition()}
                onChange={(v) => newModelSpeechRecognition.set(v)}
              />
            }
          />
        </View>
      </Dialog>

      {/* Multi-step Provider Import Dialog (H01) */}
      <Dialog
        open={importDialogOpen()}
        testID="provider-import-dialog"
        title={tr('settings.data.providerImport.dialogTitle')}
        description={tr('settings.data.providerImport.dialogDescription')}
        width={700}
        closeOnEscape={importStep() !== 'applying'}
        closeOnBackdropPress={importStep() !== 'applying'}
        onClose={() => {
          if (importStep() !== 'applying') importDialogOpen.set(false)
        }}
        footer={
          <>
            <If when={importStep() === 'providers'}>
              <Button
                variant="ghost"
                label={tr('common.back')}
                onPress={() => {
                  if (importCurrentSourceIdx() === 0) importStep.set('scan')
                  else importCurrentSourceIdx.update((i) => i - 1)
                }}
              />
            </If>
            <Button
              variant="outline"
              label={importStep() === 'done' ? tr('common.close') : tr('common.cancel')}
              disabled={importStep() === 'applying'}
              onPress={() => importDialogOpen.set(false)}
            />
            <If when={importStep() === 'scan'}>
              <Button
                variant="outline"
                icon="refresh-cw"
                label={tr('settings.data.providerImport.actions.rescan')}
                loading={importScanning()}
                onPress={() => void runImportScan()}
              />
              <Button
                testID="provider-import-next-btn"
                variant="primary"
                label={tr('settings.data.providerImport.steps.providers')}
                disabled={importScanning() || orderedSelectedSourceIds().length === 0}
                onPress={() => void advanceOrApplyImport()}
              />
            </If>
            <If when={importStep() === 'providers'}>
              <Button
                testID="provider-import-apply-btn"
                variant="primary"
                label={
                  importCurrentSourceIdx() < orderedSelectedSourceIds().length - 1
                    ? tr('settings.data.providerImport.steps.providers')
                    : tr('settings.data.providerImport.actions.import')
                }
                disabled={
                  importCurrentSourceIdx() === orderedSelectedSourceIds().length - 1 &&
                  totalSelectedImportProviders() === 0
                }
                onPress={() => void advanceOrApplyImport()}
              />
            </If>
          </>
        }
      >
        <View class="gap-3">
          <If when={importStep() === 'scan'}>
            <If when={importScanning()}>
              <Text class="text-xs text-muted-foreground py-4">
                {tr('settings.data.providerImport.scanningTitle')}
              </Text>
            </If>
            <If when={importScanError()}>{(err) => <InlineError message={err()} />}</If>
            <If when={!importScanning() && Boolean(importScanResult())}>
              <View class="gap-2">
                <View class="flex-row items-center justify-between">
                  <Text class="text-xs font-semibold text-foreground">
                    {tr('settings.data.providerImport.sourcesTitle')}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {tr('settings.data.providerImport.selectedSources', {
                      selected: orderedSelectedSourceIds().length,
                      total: (importScanResult()?.sources ?? []).filter((s) => s.selectable).length
                    })}
                  </Text>
                </View>
                <Scroll style={{ maxHeight: 300 }}>
                  <View class="gap-2 pr-1">
                    <Each of={importScanResult()?.sources ?? []}>
                      {(src) => (
                        <View class="rounded-lg border border-border bg-card p-3 flex-row items-start justify-between gap-3">
                          <View class="flex-1 min-w-0 gap-1">
                            <View class="flex-row items-center gap-1.5 flex-wrap">
                              <Text class="text-xs font-semibold text-foreground">
                                {src().name}
                              </Text>
                              <Badge
                                label={tr(
                                  `settings.data.providerImport.sourceStatus.${src().status}`
                                )}
                                variant={
                                  src().status === 'found'
                                    ? 'info'
                                    : src().status === 'error'
                                      ? 'destructive'
                                      : src().status === 'unsupported_platform'
                                        ? 'warning'
                                        : 'outline'
                                }
                              />
                              <Text class="text-xs text-muted-foreground">
                                {tr('settings.data.providerImport.providersFound', {
                                  count: src().providerCount
                                })}
                              </Text>
                            </View>
                            <If when={Boolean(src().configPath)}>
                              <Text class="text-xs font-mono text-muted-foreground truncate">
                                {src().configPath}
                              </Text>
                            </If>
                            <If when={Boolean(src().message)}>
                              <Text
                                class={`text-xs ${
                                  src().status === 'error'
                                    ? 'text-destructive'
                                    : 'text-muted-foreground'
                                }`}
                              >
                                {src().message ?? ''}
                              </Text>
                            </If>
                          </View>
                          <Checkbox
                            checked={importSelectedSources().includes(src().id)}
                            disabled={!src().selectable}
                            onChange={(checked) => toggleImportSource(src().id, checked)}
                          />
                        </View>
                      )}
                    </Each>
                  </View>
                </Scroll>
                <If when={(importScanResult()?.sources ?? []).every((s) => !s.selectable)}>
                  <View class="rounded-lg border border-border bg-muted/20 p-3 gap-1">
                    <Text class="text-xs font-semibold text-foreground">
                      {tr('settings.data.providerImport.noSourcesTitle')}
                    </Text>
                    <Text class="text-xs text-muted-foreground">
                      {tr('settings.data.providerImport.noSourcesDescription')}
                    </Text>
                  </View>
                </If>
              </View>
            </If>
          </If>

          <If when={importStep() === 'providers' && Boolean(currentImportSource())}>
            <View class="gap-2.5">
              <View class="flex-row items-center justify-between gap-2">
                <View class="flex-row items-center gap-2">
                  <Text class="text-xs font-semibold text-foreground">
                    {currentImportSource()?.name ?? ''}
                  </Text>
                  <Badge
                    label={tr('settings.data.providerImport.sourceProgress', {
                      current: importCurrentSourceIdx() + 1,
                      total: orderedSelectedSourceIds().length
                    })}
                    variant="outline"
                  />
                </View>
                <View class="flex-row gap-1.5">
                  <Button
                    variant="outline"
                    size="sm"
                    label={tr('settings.data.providerImport.actions.selectAll')}
                    onPress={() => {
                      const sid = currentImportSourceId()
                      if (!sid) return
                      importSelectedBySource.update((map) => ({
                        ...map,
                        [sid]: currentImportProviders()
                          .filter((p) => p.selectable)
                          .map((p) => p.id)
                      }))
                    }}
                  />
                  <Button
                    variant="outline"
                    size="sm"
                    label={tr('settings.data.providerImport.actions.clearSelected')}
                    onPress={() => {
                      const sid = currentImportSourceId()
                      if (!sid) return
                      importSelectedBySource.update((map) => ({ ...map, [sid]: [] }))
                    }}
                  />
                </View>
              </View>

              <Text class="text-xs text-muted-foreground">
                {tr('settings.data.providerImport.overwriteNote')}
              </Text>
              <If when={importApplyError()}>{(err) => <InlineError message={err()} />}</If>

              <Scroll style={{ maxHeight: 320 }}>
                <View class="gap-2 pr-1">
                  <If when={currentImportProviders().length === 0}>
                    <View class="rounded-lg border border-border bg-muted/20 p-4 gap-1">
                      <Text class="text-xs font-semibold text-foreground">
                        {tr('settings.data.providerImport.noProvidersTitle')}
                      </Text>
                      <Text class="text-xs text-muted-foreground">
                        {tr('settings.data.providerImport.noProvidersDescription')}
                      </Text>
                    </View>
                  </If>
                  <Each of={currentImportProviders()}>
                    {(cand) => {
                      const isChecked = () => {
                        const sid = currentImportSourceId()
                        return Boolean(
                          sid && (importSelectedBySource()[sid] ?? []).includes(cand().id)
                        )
                      }
                      const conflict = () => importConflictHint(cand())
                      return (
                        <View class="rounded-lg border border-border bg-card p-3 gap-2">
                          <View class="flex-row items-start justify-between gap-2">
                            <View class="flex-row items-start gap-2 flex-1 min-w-0">
                              <Checkbox
                                checked={isChecked()}
                                disabled={!cand().selectable}
                                onChange={(checked) => toggleImportProvider(cand().id, checked)}
                              />
                              <View class="flex-1 min-w-0 gap-1">
                                <View class="flex-row items-center gap-1.5 flex-wrap">
                                  <Text class="text-xs font-semibold text-foreground">
                                    {cand().name}
                                  </Text>
                                  <Badge
                                    label={tr(
                                      `settings.data.providerImport.targetKind.${cand().targetKind}`
                                    )}
                                    variant="outline"
                                  />
                                  <If when={cand().configured}>
                                    <Badge
                                      label={tr('settings.data.providerImport.badges.configured')}
                                      variant="secondary"
                                    />
                                  </If>
                                </View>
                                <Text class="text-xs text-muted-foreground truncate">
                                  {`${cand().targetProviderName || cand().targetProviderId}${
                                    cand().apiKeyMasked ? ` · ${cand().apiKeyMasked}` : ''
                                  }${cand().baseUrl ? ` · ${cand().baseUrl}` : ''}`}
                                </Text>
                                <If when={cand().targetKind === 'custom'}>
                                  <View class="w-56 pt-1">
                                    <Select
                                      label={tr(
                                        'settings.provider.dialog.addCustomProvider.apiType'
                                      )}
                                      value={
                                        importCustomApiTypes()[cand().id] ??
                                        toCustomImportApiType(cand().targetApiType)
                                      }
                                      items={PROVIDER_IMPORT_CUSTOM_API_TYPES.map((t) => ({
                                        value: t,
                                        title: tr(CUSTOM_IMPORT_API_TYPE_LABELS[t])
                                      }))}
                                      onChange={(val) => {
                                        if (!val) return
                                        importCustomApiTypes.update((map) => ({
                                          ...map,
                                          [cand().id]: toCustomImportApiType(val)
                                        }))
                                      }}
                                    />
                                  </View>
                                </If>
                                <If when={cand().modelPreview.length > 0}>
                                  <View class="flex-row flex-wrap gap-1 pt-0.5">
                                    <Each of={cand().modelPreview}>
                                      {(m) => <Badge label={m()} variant="secondary" />}
                                    </Each>
                                  </View>
                                </If>
                                <If when={cand().warnings.length > 0}>
                                  <View class="gap-0.5 pt-0.5">
                                    <Each of={cand().warnings}>
                                      {(w) => (
                                        <Text class="text-xs text-warning">
                                          • {tr(`settings.data.providerImport.warnings.${w()}`)}
                                        </Text>
                                      )}
                                    </Each>
                                  </View>
                                </If>
                                <If when={Boolean(conflict())}>
                                  <Text class="text-xs text-warning">• {conflict()}</Text>
                                </If>
                              </View>
                            </View>
                          </View>
                        </View>
                      )
                    }}
                  </Each>
                </View>
              </Scroll>
            </View>
          </If>

          <If when={importStep() === 'applying'}>
            <View class="py-6 gap-1">
              <Text class="text-sm font-medium text-foreground">
                {tr('settings.data.providerImport.importingTitle')}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {tr('settings.data.providerImport.importingDescription')}
              </Text>
            </View>
          </If>

          <If when={importStep() === 'done' && Boolean(importApplyResult())}>
            <View class="gap-3">
              <View class="rounded-lg border border-border bg-muted/30 p-3 gap-1.5">
                <Text class="text-sm font-semibold text-foreground">
                  {tr('settings.data.providerImport.doneTitle')}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.data.providerImport.doneDescription', {
                    count: importApplyResult()?.summary.imported ?? 0
                  })}
                </Text>
                <View class="flex-row flex-wrap gap-1.5 pt-1">
                  <Badge
                    label={`${tr('settings.data.providerImport.summary.created')}: ${importApplyResult()?.summary.created ?? 0}`}
                    variant="success"
                  />
                  <Badge
                    label={`${tr('settings.data.providerImport.summary.updated')}: ${importApplyResult()?.summary.updated ?? 0}`}
                    variant="info"
                  />
                  <Badge
                    label={`${tr('settings.data.providerImport.summary.overwritten')}: ${importApplyResult()?.summary.overwritten ?? 0}`}
                    variant="warning"
                  />
                  <Badge
                    label={`${tr('settings.data.providerImport.summary.skipped')}: ${importApplyResult()?.summary.skipped ?? 0}`}
                    variant="outline"
                  />
                  <Badge
                    label={`${tr('settings.data.providerImport.summary.models')}: ${importApplyResult()?.summary.models ?? 0}`}
                    variant="secondary"
                  />
                </View>
              </View>
              <Scroll style={{ maxHeight: 220 }}>
                <View class="gap-1.5 pr-1">
                  <Each of={importApplyResult()?.results ?? []}>
                    {(item) => (
                      <View class="rounded-md border border-border bg-card px-3 py-2 flex-row items-center justify-between gap-2">
                        <View class="flex-1 min-w-0">
                          <Text class="text-xs font-medium text-foreground truncate">
                            {`${item().name} → ${item().targetProviderName || item().targetProviderId}`}
                          </Text>
                          <Text class="text-xs text-muted-foreground">
                            {`${item().sourceName} · ${tr('settings.data.providerImport.modelsImported', { count: item().modelCount })}`}
                          </Text>
                          <If when={Boolean(item().message)}>
                            <Text class="text-xs text-muted-foreground">
                              {item().message ?? ''}
                            </Text>
                          </If>
                        </View>
                        <Badge
                          label={tr(`settings.data.providerImport.resultStatus.${item().status}`)}
                          variant={
                            item().status === 'created'
                              ? 'success'
                              : item().status === 'overwritten'
                                ? 'warning'
                                : item().status === 'skipped'
                                  ? 'outline'
                                  : 'info'
                          }
                        />
                      </View>
                    )}
                  </Each>
                </View>
              </Scroll>
            </View>
          </If>
        </View>
      </Dialog>

      {/* Remove API Key Confirmation (H02) */}
      <ConfirmDialog
        open={removeKeyConfirmOpen()}
        title={tr('settings.provider.connectionEditor.removeKey')}
        description={tr('settings.provider.connectionEditor.removeKeyDescription')}
        confirmLabel={tr('settings.provider.connectionEditor.removeKey')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={removingKey()}
        onConfirm={() => void confirmRemoveApiKey()}
        onCancel={() => {
          if (!removingKey()) removeKeyConfirmOpen.set(false)
        }}
      />

      {/* Delete Custom Provider Confirmation (H09) */}
      <ConfirmDialog
        open={deleteProviderConfirmOpen()}
        title={tr('settings.provider.dialog.deleteProvider.title')}
        description={tr('settings.provider.dialog.deleteProvider.content', {
          name: activeProvider()?.name ?? ''
        })}
        confirmLabel={tr('settings.provider.dialog.deleteProvider.confirm')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={deletingProvider()}
        onConfirm={() => void confirmDeleteProvider()}
        onCancel={() => {
          if (!deletingProvider()) deleteProviderConfirmOpen.set(false)
        }}
      />
    </View>
  )
}

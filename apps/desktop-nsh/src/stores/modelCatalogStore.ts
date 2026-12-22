import { computed, signal, Storage } from 'nsh'
import {
  coreStatus,
  createConfigClient,
  createModelClient,
  createOnboardingClient,
  createProviderCatalogClient,
  createProviderClient
} from '../api'

const ONBOARDING_DISMISSED_KEY = 'deepchat.nsh.onboardingDismissed'

export interface ModelSummary {
  id: string
  name: string
  providerId: string
  reasoning?: boolean
  vision?: boolean
  functionCall?: boolean
}

export interface ProviderSummaryItem {
  id: string
  name: string
  apiType: string
  enable: boolean
  models: ModelSummary[]
}

export type PermissionModeOption = 'full_access' | 'default'

export function isAcpProvider(provider: { id?: string | null; apiType?: string | null }): boolean {
  return provider.id === 'acp' || provider.apiType === 'acp'
}

export const providerSummaries = signal<ProviderSummaryItem[]>([])
export const catalogLoading = signal<boolean>(false)
export const catalogLoaded = signal<boolean>(false)

export const selectedProviderId = signal<string>('')
export const selectedModelId = signal<string>('')
export const thinkingEffort = signal<'off' | 'low' | 'medium' | 'high'>('medium')
export const permissionMode = signal<PermissionModeOption>('full_access')
export const temperatureSetting = signal<number>(0.7)
export const maxTokensSetting = signal<number>(4096)
export const systemPromptSetting = signal<string>('')
export const onboardingRequired = signal<boolean>(false)
export const onboardingDismissed = signal<boolean>(false)

export async function dismissOnboarding(): Promise<void> {
  onboardingDismissed.set(true)
  onboardingRequired.set(false)
  try {
    await Storage.setItem(ONBOARDING_DISMISSED_KEY, '1')
  } catch {
    // ignore storage errors in headless environments
  }
  if (coreStatus().state === 'ready') {
    await Promise.allSettled([
      createOnboardingClient().complete({ force: true }),
      createConfigClient().setSetting('init_complete', true)
    ])
  }
}

export const llmProviders = computed(() => providerSummaries().filter((p) => !isAcpProvider(p)))
export const enabledProviders = computed(() => llmProviders().filter((p) => p.enable))
export const enabledProviderGroups = computed(() =>
  enabledProviders().filter((p) => p.models.length > 0)
)
export const availableModels = computed(() => enabledProviders().flatMap((p) => p.models))

export const selectedModelInfo = computed(
  () =>
    availableModels().find(
      (m) => m.providerId === selectedProviderId() && m.id === selectedModelId()
    ) ??
    availableModels()[0] ??
    null
)

/**
 * Seeds deterministic offline fixture models for headless UI tests when Headless Core is disabled.
 * Never called during normal desktop startup so real users never see fake placeholder models.
 */
export function seedOfflinePreviewCatalog(): void {
  if (providerSummaries().length > 0) return
  providerSummaries.set([
    {
      id: 'openai',
      name: 'OpenAI',
      apiType: 'openai',
      enable: true,
      models: [
        { id: 'gpt-5', name: 'GPT-5', providerId: 'openai', reasoning: true, vision: true },
        { id: 'gpt-4.1', name: 'GPT-4.1', providerId: 'openai', vision: true }
      ]
    },
    {
      id: 'anthropic',
      name: 'Anthropic',
      apiType: 'anthropic',
      enable: true,
      models: [
        {
          id: 'claude-sonnet-4-5',
          name: 'Claude Sonnet 4.5',
          providerId: 'anthropic',
          reasoning: true,
          vision: true
        }
      ]
    }
  ])
  selectedProviderId.set('openai')
  selectedModelId.set('gpt-5')
  catalogLoaded.set(true)
  catalogLoading.set(false)
}

export function selectModel(providerId: string, modelId: string, persist = false): void {
  selectedProviderId.set(providerId)
  selectedModelId.set(modelId)
  if (persist && coreStatus().state === 'ready') {
    void createConfigClient()
      .setSetting('preferredModel', { providerId, modelId } as never)
      .catch(() => {})
  }
}

export function resolveModelDisplayName(
  modelId?: string | null,
  providerId?: string | null
): string | null {
  const trimmed = modelId?.trim()
  if (!trimmed) return null
  const all = providerSummaries().flatMap((p) => p.models)
  const exact = all.find((m) => m.id === trimmed && (!providerId || m.providerId === providerId))
  if (exact) return exact.name
  const byId = all.find((m) => m.id === trimmed)
  return byId?.name ?? trimmed
}

function isSelectableChatModel(model: { type?: string; enabled?: boolean }): boolean {
  if (model.enabled === false) return false
  if (model.type && model.type !== 'chat') return false
  return true
}

export async function loadModelCatalog(): Promise<void> {
  if (coreStatus().state !== 'ready') {
    return
  }
  catalogLoading.set(true)
  try {
    const providerClient = createProviderClient()
    const catalogClient = createProviderCatalogClient()
    const modelClient = createModelClient()
    const configClient = createConfigClient()

    const [
      rawSummaries,
      agentCfgRes,
      preferredRes,
      defaultRes,
      onboardingStateRes,
      dismissedCfgRes,
      localDismissed
    ] = await Promise.all([
      providerClient.getProviderSummaries(),
      configClient.resolveDeepChatAgentConfig('deepchat').catch(() => undefined),
      configClient.getSetting('preferredModel').catch(() => undefined),
      configClient.getSetting('defaultModel').catch(() => undefined),
      createOnboardingClient()
        .getState()
        .catch(() => null),
      configClient.getSetting('init_complete').catch(() => undefined),
      Storage.getItem(ONBOARDING_DISMISSED_KEY).catch(() => null)
    ])
    // Match original DeepChat ModelProviderSettings.vue: ACP is managed separately on ACP Agent page.
    const summaries = rawSummaries.filter((p) => !isAcpProvider(p))
    const enabled = summaries.filter((p) => p.enable)
    const enabledIds = enabled.map((p) => p.id)

    const catalogByProvider = new Map<string, ModelSummary[]>()
    if (enabledIds.length > 0) {
      try {
        const snapshots = await catalogClient.listCatalogs(enabledIds)
        for (const snap of snapshots) {
          const models = (snap.models ?? [])
            .filter((m) => isSelectableChatModel(m))
            .map((m) => ({
              id: m.id,
              name: m.name || m.id,
              providerId: snap.providerId,
              reasoning: Boolean(m.reasoning),
              vision: Boolean(m.vision),
              functionCall: Boolean(m.functionCall)
            }))
          catalogByProvider.set(snap.providerId, models)
        }
      } catch (err) {
        console.warn('[ModelCatalogStore] listCatalogs fallback:', err)
      }
    }

    const missingEnabledIds = enabled
      .filter((p) => !catalogByProvider.get(p.id)?.length)
      .map((p) => p.id)

    if (missingEnabledIds.length > 0) {
      const fallbackEntries = await Promise.all(
        missingEnabledIds.map(async (providerId) => {
          try {
            const raw = await modelClient.getDbProviderModels(providerId)
            const models = raw
              .filter((m) => isSelectableChatModel(m))
              .map((m) => ({
                id: m.id,
                name: m.name || m.id,
                providerId,
                reasoning: Boolean(m.reasoning),
                vision: Boolean(m.vision),
                functionCall: Boolean(m.functionCall)
              }))
            return [providerId, models] as const
          } catch {
            return [providerId, [] as ModelSummary[]] as const
          }
        })
      )
      for (const [providerId, models] of fallbackEntries) {
        catalogByProvider.set(providerId, models)
      }
    }

    const nextList: ProviderSummaryItem[] = summaries.map((p) => ({
      id: p.id,
      name: p.name,
      apiType: p.apiType,
      enable: p.enable,
      models: p.enable ? (catalogByProvider.get(p.id) ?? []) : []
    }))

    providerSummaries.set(nextList)
    const alreadyDismissed =
      onboardingDismissed() ||
      Boolean(dismissedCfgRes) ||
      localDismissed === '1' ||
      onboardingStateRes?.status === 'completed'
    onboardingDismissed.set(alreadyDismissed)
    onboardingRequired.set(enabled.length === 0 && !alreadyDismissed)

    const allEnabledModels = nextList.filter((p) => p.enable).flatMap((p) => p.models)
    const findModel = (sel?: { providerId?: string; modelId?: string } | null) =>
      sel?.providerId && sel?.modelId
        ? allEnabledModels.find((m) => m.providerId === sel.providerId && m.id === sel.modelId)
        : undefined

    const agentCfg = agentCfgRes
    if (agentCfg?.permissionMode === 'default' || agentCfg?.permissionMode === 'full_access') {
      permissionMode.set(agentCfg.permissionMode)
    }
    const agentPreset = agentCfg?.defaultModelPreset as
      | { providerId?: string; modelId?: string }
      | undefined
    const preferred = preferredRes as { providerId?: string; modelId?: string } | undefined
    const defModel = defaultRes as { providerId?: string; modelId?: string } | undefined

    const currentValid = findModel({
      providerId: selectedProviderId(),
      modelId: selectedModelId()
    })
    const chosen =
      currentValid ??
      findModel(agentPreset) ??
      findModel(preferred) ??
      findModel(defModel) ??
      allEnabledModels[0]
    if (chosen) {
      selectModel(chosen.providerId, chosen.id, false)
    }
  } catch (error) {
    console.warn('[ModelCatalogStore] failed to load catalog:', error)
  } finally {
    catalogLoading.set(false)
    catalogLoaded.set(true)
  }
}

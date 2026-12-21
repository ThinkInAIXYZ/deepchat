import { computed, signal } from 'nsh'
import { coreStatus, createModelClient, createProviderClient } from '../api'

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

export const providerSummaries = signal<ProviderSummaryItem[]>([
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

export const selectedProviderId = signal<string>('openai')
export const selectedModelId = signal<string>('gpt-5')
export const thinkingEffort = signal<'off' | 'low' | 'medium' | 'high'>('medium')
export const temperatureSetting = signal<number>(0.7)
export const maxTokensSetting = signal<number>(4096)
export const systemPromptSetting = signal<string>('')
export const onboardingRequired = signal<boolean>(false)

export const enabledProviders = computed(() => providerSummaries().filter((p) => p.enable))
export const availableModels = computed(() => enabledProviders().flatMap((p) => p.models))

export const selectedModelInfo = computed(
  () =>
    availableModels().find(
      (m) => m.providerId === selectedProviderId() && m.id === selectedModelId()
    ) ??
    availableModels()[0] ??
    null
)

export function selectModel(providerId: string, modelId: string): void {
  selectedProviderId.set(providerId)
  selectedModelId.set(modelId)
}

export async function loadModelCatalog(): Promise<void> {
  if (coreStatus().state !== 'ready') {
    return
  }
  try {
    const providerClient = createProviderClient()
    const modelClient = createModelClient()
    const summaries = await providerClient.getProviderSummaries()
    const enabled = summaries.filter((p) => p.enable)
    const nextList: ProviderSummaryItem[] = []
    for (const p of summaries) {
      let models: ModelSummary[] = []
      if (p.enable) {
        try {
          const raw = await modelClient.getDbProviderModels(p.id)
          models = raw
            .filter((m) => m.enabled !== false)
            .map((m) => ({
              id: m.id,
              name: m.name || m.id,
              providerId: p.id,
              reasoning: Boolean(m.reasoning),
              vision: Boolean(m.vision),
              functionCall: Boolean(m.functionCall)
            }))
        } catch {
          models = []
        }
      }
      nextList.push({
        id: p.id,
        name: p.name,
        apiType: p.apiType,
        enable: p.enable,
        models
      })
    }
    if (nextList.length > 0) {
      providerSummaries.set(nextList)
    }
    onboardingRequired.set(enabled.length === 0)
    const firstModel = nextList.find((p) => p.enable && p.models.length > 0)?.models[0]
    if (firstModel && !selectedModelInfo()) {
      selectModel(firstModel.providerId, firstModel.id)
    }
  } catch (error) {
    console.warn('[ModelCatalogStore] failed to load catalog:', error)
  }
}

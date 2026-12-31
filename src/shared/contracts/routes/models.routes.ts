import {
  type EntityId,
  type ImageGenerationOptions,
  type ProviderModelSummary,
  type TtsSettings,
  type VideoGenerationOptions,
  defineRouteContract,
  type,
  type RouteContractInput,
  type RouteContractOutput
} from '../common'
import type {
  ModelCapabilities,
  ModelConfigExportEntry,
  ModelConfig,
  ProviderModelCatalog,
  ProviderModelConfigEntry
} from '../domainSchemas'
import { ApiEndpointType, ModelType, NEW_API_ENDPOINT_TYPES } from '../../model'
import type { ReasoningEffort, ReasoningVisibility, Verbosity } from '../../types/model-db'
import type {
  CapabilityRouteOverride,
  CapabilitySnapshotQuery
} from '../../types/model-capabilities'

export const MODEL_INVOKE_MAX_TOTAL_INPUT_CHARACTERS = 4 * 1024 * 1024

export const MODEL_INVOKE_MAX_OUTPUT_CHARACTERS = 3 * 1024 * 1024

export type ModelInvokeUsage = {
  promptTokens: number
  completionTokens: number
  totalTokens: number
  cachedTokens?: number
  cacheWriteTokens?: number
}

export type ModelInvokeLatency = {
  queueMs: number
  firstEventMs: number | null
  firstTextMs: number | null
  totalMs: number
}

export type ModelInvokeProviderFailure = { statusCode?: number; retryable: boolean }

export type ModelInvokeEvent =
  | { type: 'text_delta'; text: string }
  | { type: 'reasoning_delta'; text: string }
  | { type: 'usage'; usage: ModelInvokeUsage }
  | {
      type: 'rate_limit'
      providerId: EntityId
      qpsLimit: number
      currentQps: number
      queueLength: number
      estimatedWaitTimeMs?: number
    }
  | {
      type: 'stop'
      reason: 'tool_use' | 'max_tokens' | 'max_turn_requests' | 'error' | 'complete'
    }

type ModelInvokeMessage = { role: 'system' | 'user' | 'assistant'; content: string }

export const modelsInvokeRoute = defineRouteContract({
  name: 'models.invoke',
  input: type<{
    providerId: EntityId
    modelId: string
    messages: ModelInvokeMessage[]
    temperature?: number
    maxTokens?: number
  }>(),
  output: type<{
    providerId: EntityId
    modelId: string
    text: string
    reasoning?: string
    usage?: ModelInvokeUsage
    finishReason: 'tool_use' | 'max_tokens' | 'max_turn_requests' | 'error' | 'complete'
    latency: ModelInvokeLatency
  }>()
})

export type ModelInvokeInput = RouteContractInput<typeof modelsInvokeRoute>

export type ModelInvokeOutput = RouteContractOutput<typeof modelsInvokeRoute>

export const modelsGetProviderCatalogRoute = defineRouteContract({
  name: 'models.getProviderCatalog',
  input: type<{ providerId: EntityId }>(),
  output: type<{ catalog: ProviderModelCatalog }>()
})

export const modelsListRuntimeRoute = defineRouteContract({
  name: 'models.listRuntime',
  input: type<{ providerId: EntityId }>(),
  output: type<{ models: ProviderModelSummary[] }>()
})

export const modelsSetStatusRoute = defineRouteContract({
  name: 'models.setStatus',
  input: type<{
    providerId: EntityId
    modelId: string
    enabled: boolean
  }>(),
  output: type<{
    providerId: EntityId
    modelId: string
    enabled: boolean
  }>()
})

export const modelsAddCustomRoute = defineRouteContract({
  name: 'models.addCustom',
  input: type<{
    providerId: EntityId
    model: {
      id: string
      name: string
      enabled?: boolean
      vision?: boolean
      functionCall?: boolean
      reasoning?: boolean
      reasoningEffortOptions?: ReasoningEffort[]
      enableSearch?: boolean
      type?: ModelType
      contextLength?: number
      maxTokens?: number
      description?: string
      supportedEndpointTypes?: Array<(typeof NEW_API_ENDPOINT_TYPES)[number]>
      selectableEndpointTypes?: Array<(typeof NEW_API_ENDPOINT_TYPES)[number]>
      endpointType?: (typeof NEW_API_ENDPOINT_TYPES)[number]
      ownedBy?: string
      [key: string]: unknown
    }
  }>(),
  output: type<{ model: ProviderModelSummary }>()
})

export const modelsSaveCustomRoute = defineRouteContract({
  name: 'models.saveCustom',
  input: type<{
    providerId: EntityId
    originalModelId?: string
    model: {
      id: string
      name: string
      enabled?: boolean
      vision?: boolean
      functionCall?: boolean
      reasoning?: boolean
      reasoningEffortOptions?: ReasoningEffort[]
      enableSearch?: boolean
      type?: ModelType
      contextLength?: number
      maxTokens?: number
      description?: string
      supportedEndpointTypes?: Array<(typeof NEW_API_ENDPOINT_TYPES)[number]>
      selectableEndpointTypes?: Array<(typeof NEW_API_ENDPOINT_TYPES)[number]>
      endpointType?: (typeof NEW_API_ENDPOINT_TYPES)[number]
      ownedBy?: string
      [key: string]: unknown
    }
    config: ModelConfig
  }>(),
  output: type<{ model: ProviderModelSummary }>()
})

export const modelsRemoveCustomRoute = defineRouteContract({
  name: 'models.removeCustom',
  input: type<{ providerId: EntityId; modelId: string }>(),
  output: type<{ removed: boolean }>()
})

export const modelsUpdateCustomRoute = defineRouteContract({
  name: 'models.updateCustom',
  input: type<{
    providerId: EntityId
    modelId: string
    updates: Partial<ProviderModelSummary>
  }>(),
  output: type<{ updated: boolean }>()
})

export const modelsGetConfigRoute = defineRouteContract({
  name: 'models.getConfig',
  input: type<{
    modelId: string
    providerId?: string
    routeOverride?: CapabilityRouteOverride
  }>(),
  output: type<{ config: ModelConfig }>()
})

export type PublicModelConfig = {
  temperature?: number
  topP?: number
  vision: boolean
  speechRecognition?: boolean
  functionCall: boolean
  reasoning: boolean
  type: ModelType
  isUserDefined?: boolean
  thinkingBudget?: number
  reasoningEffort?: ReasoningEffort
  reasoningVisibility?: ReasoningVisibility
  verbosity?: Verbosity
  apiEndpoint?: ApiEndpointType
  endpointType?: (typeof NEW_API_ENDPOINT_TYPES)[number]
  enableSearch?: boolean
  forcedSearch?: boolean
  searchStrategy?: 'turbo' | 'balanced' | 'precise'
  imageGeneration?: ImageGenerationOptions
  videoGeneration?: VideoGenerationOptions
  tts?: TtsSettings
  maxTokens: number
  contextLength: number
  maxCompletionTokens?: number
  [key: string]: unknown
}

type PublicModelConfigInput = {
  [P in keyof PublicModelConfig as Exclude<P, 'isUserDefined'>]: PublicModelConfig[P]
}

export const modelsGetPublicConfigRoute = defineRouteContract({
  name: 'models.getPublicConfig',
  input: type<{ modelId: string; providerId: EntityId }>(),
  output: type<{ config: PublicModelConfig }>()
})

export const modelsSetPublicConfigRoute = defineRouteContract({
  name: 'models.setPublicConfig',
  input: type<{
    modelId: string
    providerId: EntityId
    config: PublicModelConfigInput
  }>(),
  output: type<RouteContractOutput<typeof modelsGetPublicConfigRoute>>()
})

export const modelsSetConfigRoute = defineRouteContract({
  name: 'models.setConfig',
  input: type<{
    modelId: string
    providerId: EntityId
    config: ModelConfig
  }>(),
  output: type<{ config: ModelConfig }>()
})

export const modelsResetConfigRoute = defineRouteContract({
  name: 'models.resetConfig',
  input: type<{ modelId: string; providerId: EntityId }>(),
  output: type<{ reset: boolean }>()
})

export const modelsGetProviderConfigsRoute = defineRouteContract({
  name: 'models.getProviderConfigs',
  input: type<{ providerId: EntityId }>(),
  output: type<{ configs: ProviderModelConfigEntry[] }>()
})

export const modelsHasUserConfigRoute = defineRouteContract({
  name: 'models.hasUserConfig',
  input: type<{ modelId: string; providerId: EntityId }>(),
  output: type<{ hasConfig: boolean }>()
})

export const modelsExportConfigsRoute = defineRouteContract({
  name: 'models.exportConfigs',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ configs: Record<string, ModelConfigExportEntry> }>()
})

export const modelsImportConfigsRoute = defineRouteContract({
  name: 'models.importConfigs',
  input: type<{ configs: Record<string, ModelConfigExportEntry>; overwrite?: boolean }>(),
  output: type<{ imported: boolean; overwrite: boolean }>()
})

export const modelsSetBatchStatusRoute = defineRouteContract({
  name: 'models.setBatchStatus',
  input: type<{ providerId: EntityId; updates: Array<{ modelId: string; enabled: boolean }> }>(),
  output: type<{ results: Array<{ modelId: string; enabled: boolean }> }>()
})

export const modelsGetCapabilitiesRoute = defineRouteContract({
  name: 'models.getCapabilities',
  input: type<CapabilitySnapshotQuery>(),
  output: type<{ capabilities: ModelCapabilities }>()
})

export const modelsTranscribeAudioRoute = defineRouteContract({
  name: 'models.transcribeAudio',
  input: type<{
    providerId: EntityId
    modelId: string
    audioBase64: string
    mimeType: string
    filename?: string
  }>(),
  output: type<{ text: string }>()
})

import type { ReasoningEffort, ReasoningPortrait, Verbosity } from './model-db'
import type { ApiEndpointType, ModelType, NEW_API_ENDPOINT_TYPES } from '../model'
import type { ModelRequestPolicy } from '../modelRequestPolicy'
import type { ToolMode } from '../toolMode'

export type ResolvedCapabilityIdentity =
  | {
      providerId: string
      requestModelId: string
      catalogMatched: true
      catalogModelId: string
    }
  | {
      providerId: string
      requestModelId: string
      catalogMatched: false
      catalogModelId: null
    }

export interface CapabilityRouteOverride {
  apiEndpoint?: ApiEndpointType
  endpointType?: (typeof NEW_API_ENDPOINT_TYPES)[number]
  supportedEndpointTypes?: Array<(typeof NEW_API_ENDPOINT_TYPES)[number]>
  type?: ModelType
  ownedBy?: string
}

export interface CapabilitySnapshotQuery {
  providerId: string
  modelId: string
  routeOverride?: CapabilityRouteOverride
  reasoningEnabled?: boolean
}

export interface MediaSettingsCapabilities {
  image: boolean
  video: boolean
}

export type ResolvedModelCapabilitySnapshot = {
  identity: ResolvedCapabilityIdentity
  mediaSettings: MediaSettingsCapabilities
  defaultToolMode?: ToolMode
  requestPolicy: ModelRequestPolicy
  supportsAudioInput: boolean
  supportsReasoning: boolean
  reasoningPortrait: ReasoningPortrait | null
  thinkingBudgetRange: {
    min?: number
    max?: number
    default?: number
    minOutputTokens?: number
    minOutputTokensForEffort?: number
  }
  supportsSearch: boolean
  searchExecution?: 'provider'
  searchDefaults: {
    default?: boolean
    forced?: boolean
    strategy?: 'turbo' | 'max'
  }
  temperatureCapability: boolean | undefined
  supportsTemperatureControl: boolean
  supportsReasoningEffort: boolean
  reasoningEffortDefault: ReasoningEffort | undefined
  supportsVerbosity: boolean
  verbosityDefault: Verbosity | undefined
}

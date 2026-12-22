import { getUnqualifiedModelId, normalizeCanonicalModelId, normalizeModelIdText } from './modelId'
import type { SessionGenerationSettings } from './types/agent-interface'
import type { ReasoningEffort, ReasoningPortrait } from './types/model-db'

const THINKING_SUFFIX = ':thinking'
const MINIMAX_ADAPTIVE_THINKING_PROVIDER_IDS = new Set(['minimax', 'minimax-cn', 'minimax-global'])
const FIXED_TEMPERATURE_MODELS = new Set([
  'kimi-k2.5',
  'kimi-k2.6',
  'kimi-for-coding',
  'kimi-k2.7-code',
  'kimi-k2.7-code-highspeed',
  'moonshotai/kimi-k2.5',
  'moonshotai/kimi-k2.6'
])
// Kimi K3 and its K3.1 variants reject every temperature other than 1, so the
// request builder never sends one for the family. The bundled catalog marks the
// Moonshot entries with `"temperature": false`, but gateway providers publish
// the same models without that flag, and persisted sessions keep the 0.6
// default, so recognition has to key off the model identity itself. Routing
// tiers (`fast`, `spot`, `batch`, `free`, `cloud`) and snapshot ids serve the
// same weights and inherit the same constraint.
const KIMI_K3_ROUTING_SUFFIXES = ['-batch', '-free', '-fast', '-spot', '-latest', '-cloud']
const KIMI_K3_FAMILY_BASE_MODEL_ID =
  /^(?:coding-)?kimi-k3(?:-1)?(?:-pro(?:-(?:prime|flex|us|highspeed))?)?(?:-\d{4,8})?$/

const stripKimiK3RoutingSuffixes = (canonicalModelId: string): string => {
  let strippedModelId = canonicalModelId
  let stripped = true
  while (stripped) {
    stripped = false
    for (const suffix of KIMI_K3_ROUTING_SUFFIXES) {
      if (!strippedModelId.endsWith(suffix)) continue
      strippedModelId = strippedModelId.slice(0, -suffix.length)
      stripped = true
    }
  }
  return strippedModelId
}

export const MOONSHOT_KIMI_THINKING_ENABLED_TEMPERATURE = 1.0
export const MOONSHOT_KIMI_THINKING_DISABLED_TEMPERATURE = 0.6

export type RequestParameterPolicy<T> =
  | { mode: 'passthrough' }
  | { mode: 'fixed'; value: T }
  | { mode: 'omit' }

export interface ModelRequestPolicy {
  temperature: RequestParameterPolicy<number>
  topP: RequestParameterPolicy<number>
  reasoning: RequestParameterPolicy<boolean>
}

export interface MoonshotKimiTemperaturePolicy {
  modelId: string
  baseModelId: string
  isThinkingVariant: boolean
  lockTemperatureControl: true
  thinkingEnabledTemperature: typeof MOONSHOT_KIMI_THINKING_ENABLED_TEMPERATURE
  thinkingDisabledTemperature: typeof MOONSHOT_KIMI_THINKING_DISABLED_TEMPERATURE
}

export interface ResolvedMoonshotKimiTemperaturePolicy extends MoonshotKimiTemperaturePolicy {
  reasoningEnabled: boolean
  temperature: number
}

const passthrough = <T>(): RequestParameterPolicy<T> => ({ mode: 'passthrough' })

export const createPassthroughModelRequestPolicy = (): ModelRequestPolicy => ({
  temperature: passthrough(),
  topP: passthrough(),
  reasoning: passthrough()
})

export const resolveCapabilityAwareRequestParameterPolicy = <T>(
  policy: RequestParameterPolicy<T>,
  supported: boolean | null | undefined
): RequestParameterPolicy<T> => {
  if (policy.mode !== 'passthrough' || supported !== false) {
    return policy
  }

  return { mode: 'omit' }
}

export const isKimiK3ModelId = (modelId: string | null | undefined): boolean =>
  KIMI_K3_FAMILY_BASE_MODEL_ID.test(stripKimiK3RoutingSuffixes(normalizeCanonicalModelId(modelId)))

export const isMiniMaxM3AdaptiveThinkingModel = (
  providerId: string | null | undefined,
  modelId: string | null | undefined
): boolean => {
  const normalizedProviderId = providerId?.trim().toLowerCase()
  if (!normalizedProviderId || !MINIMAX_ADAPTIVE_THINKING_PROVIDER_IDS.has(normalizedProviderId)) {
    return false
  }

  return getUnqualifiedModelId(modelId) === 'minimax-m3'
}

// Gateway `-free` / `:free` SKUs share the MiniMax-M3 prefix but are distinct models.
// Keep official M3 family IDs such as MiniMax-M3, M3 Preview, and M3.1 Flash.
const isMiniMaxM3FamilyAdaptiveThinkingModelId = (modelId: string): boolean =>
  !modelId.endsWith('-free') && !modelId.endsWith(':free') && /^minimax-m3(?:[.-]|$)/.test(modelId)

const isMiniMaxM4AdaptiveThinkingModelId = (modelId: string): boolean =>
  modelId === 'minimax-m4' || modelId === 'minimax-m4-highspeed'

export function resolveAnthropicThinking(
  modelId: string | undefined,
  portrait: ReasoningPortrait | null | undefined,
  settings: Pick<
    SessionGenerationSettings,
    'reasoningEffort' | 'thinkingBudget' | 'reasoningVisibility'
  >
): {
  thinking?: { type: 'adaptive' | 'disabled' } | { type: 'enabled'; budgetTokens: number }
  effort?: ReasoningEffort
} {
  const { reasoningEffort: effort, thinkingBudget: budget, reasoningVisibility } = settings
  const id = getUnqualifiedModelId(modelId)
  // M4 and M4-Highspeed require adaptive thinking even when a gateway has no reasoning metadata.
  if (isMiniMaxM4AdaptiveThinkingModelId(id)) {
    return { thinking: { type: 'adaptive' }, effort: effort === 'none' ? undefined : effort }
  }

  const adaptiveByDefault = isMiniMaxM3FamilyAdaptiveThinkingModelId(id)
  const adaptive = adaptiveByDefault || portrait?.mode === 'effort'
  const alwaysOn =
    adaptive &&
    portrait?.defaultEnabled === true &&
    portrait.effortOptions?.includes('none') === false
  if (effort === 'none' || budget === 0) {
    return alwaysOn
      ? { thinking: { type: 'adaptive' }, effort: effort ? portrait?.effort : undefined }
      : { thinking: { type: 'disabled' } }
  }
  if (adaptive) {
    return adaptiveByDefault || alwaysOn || effort || budget || reasoningVisibility
      ? { thinking: { type: 'adaptive' }, effort }
      : {}
  }
  return budget !== undefined && budget > 0
    ? { thinking: { type: 'enabled', budgetTokens: budget }, effort }
    : { effort }
}

export const getMoonshotKimiTemperaturePolicy = (
  _providerId: string | null | undefined,
  modelId: string | null | undefined
): MoonshotKimiTemperaturePolicy | null => {
  const normalizedModelId = normalizeModelIdText(modelId)
  if (!normalizedModelId) {
    return null
  }

  const isThinkingVariant = normalizedModelId.endsWith(THINKING_SUFFIX)
  const baseModelId = isThinkingVariant
    ? normalizedModelId.slice(0, -THINKING_SUFFIX.length)
    : normalizedModelId

  if (!FIXED_TEMPERATURE_MODELS.has(baseModelId)) {
    return null
  }

  return {
    modelId: normalizedModelId,
    baseModelId,
    isThinkingVariant,
    lockTemperatureControl: true,
    thinkingEnabledTemperature: MOONSHOT_KIMI_THINKING_ENABLED_TEMPERATURE,
    thinkingDisabledTemperature: MOONSHOT_KIMI_THINKING_DISABLED_TEMPERATURE
  }
}

export const resolveMoonshotKimiTemperaturePolicy = (
  providerId: string | null | undefined,
  modelId: string | null | undefined,
  reasoningEnabled: boolean | null | undefined
): ResolvedMoonshotKimiTemperaturePolicy | null => {
  const policy = getMoonshotKimiTemperaturePolicy(providerId, modelId)
  if (!policy) {
    return null
  }

  const effectiveReasoningEnabled = policy.isThinkingVariant ? true : reasoningEnabled === true

  return {
    ...policy,
    reasoningEnabled: effectiveReasoningEnabled,
    temperature: effectiveReasoningEnabled
      ? policy.thinkingEnabledTemperature
      : policy.thinkingDisabledTemperature
  }
}

export const resolveModelRequestPolicy = (
  providerId: string | null | undefined,
  modelId: string | null | undefined,
  reasoningEnabled: boolean | null | undefined
): ModelRequestPolicy => {
  if (isKimiK3ModelId(modelId)) {
    return {
      temperature: { mode: 'omit' },
      topP: { mode: 'omit' },
      reasoning: { mode: 'fixed', value: true }
    }
  }

  if (isMiniMaxM3AdaptiveThinkingModel(providerId, modelId) && reasoningEnabled === true) {
    return {
      temperature: { mode: 'omit' },
      topP: passthrough(),
      reasoning: passthrough()
    }
  }

  const kimiPolicy = resolveMoonshotKimiTemperaturePolicy(providerId, modelId, reasoningEnabled)
  if (!kimiPolicy) {
    return createPassthroughModelRequestPolicy()
  }

  return {
    temperature: { mode: 'fixed', value: kimiPolicy.temperature },
    topP: passthrough(),
    reasoning: { mode: 'fixed', value: kimiPolicy.reasoningEnabled }
  }
}

export const applyRequestParameterPolicy = <T>(
  policy: RequestParameterPolicy<T>,
  value: T | undefined
): T | undefined => {
  switch (policy.mode) {
    case 'fixed':
      return policy.value
    case 'omit':
      return undefined
    case 'passthrough':
    default:
      return value
  }
}

export const applyModelRequestPolicy = <
  T extends {
    reasoning?: boolean
    temperature?: number
    topP?: number
  }
>(
  value: T,
  policy: ModelRequestPolicy
): T => {
  if (
    policy.temperature.mode === 'passthrough' &&
    policy.topP.mode === 'passthrough' &&
    policy.reasoning.mode === 'passthrough'
  ) {
    return value
  }

  return {
    ...value,
    reasoning: applyRequestParameterPolicy(policy.reasoning, value.reasoning),
    temperature: applyRequestParameterPolicy(policy.temperature, value.temperature),
    topP: applyRequestParameterPolicy(policy.topP, value.topP)
  }
}

export const applyMoonshotKimiReasoningTemperaturePolicy = <
  T extends {
    reasoning?: boolean
    temperature?: number
  }
>(
  providerId: string | null | undefined,
  modelId: string | null | undefined,
  value: T
): T => {
  const resolved = resolveMoonshotKimiTemperaturePolicy(providerId, modelId, value.reasoning)
  if (!resolved) {
    return value
  }

  return {
    ...value,
    reasoning: resolved.reasoningEnabled,
    temperature: resolved.temperature
  }
}

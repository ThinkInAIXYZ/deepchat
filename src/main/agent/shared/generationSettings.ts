import {
  PERSISTED_REASONING_EFFORT_RESET,
  type PersistedSessionGenerationRow,
  type PersistedSessionGenerationSettings
} from '@/session/data/contracts'
import type { ProviderModelResolutionPort } from '@/provider/settings'
import type { PromptSettingsPort } from '@/agent/promptSettings'
import type { SessionGenerationSettings } from '@shared/types/agent-interface'
import type { ReasoningPortrait } from '@shared/types/model-db'
import type { ResolvedModelCapabilitySnapshot } from '@shared/types/model-capabilities'
import {
  getReasoningEffectiveEnabledForProvider,
  hasAnthropicReasoningToggle,
  hasThinkingBudgetSupport,
  isReasoningEffort,
  normalizeAnthropicReasoningVisibilityValue,
  normalizeReasoningEffortValue,
  normalizeReasoningVisibilityValue,
  isVerbosity
} from '@shared/types/model-db'
import {
  normalizeLegacyThinkingBudgetValue,
  parseFiniteNumericValue,
  toValidNonNegativeInteger,
  validateGenerationNumericField
} from '@shared/utils/generationSettingsValidation'
import {
  DEFAULT_MODEL_MAX_TOKENS,
  DEFAULT_MODEL_TIMEOUT,
  MODEL_TIMEOUT_MAX_MS,
  MODEL_TIMEOUT_MIN_MS,
  resolveModelTokenLimits
} from '@shared/modelConfigDefaults'
import { normalizeImageGenerationOptions } from '@shared/imageGenerationSettings'
import { normalizeVideoGenerationOptions } from '@shared/videoGenerationSettings'
import { capAgentRequestMaxTokens } from './generationLimits'
import {
  assertProviderModelRuntimeFacts,
  resolveProviderModelRuntimeFacts,
  type ProviderModelRuntimeFacts
} from './providerModelRuntimeFacts'

export {
  PERSISTED_REASONING_EFFORT_RESET,
  type PersistedSessionGenerationRow,
  type PersistedSessionGenerationSettings
} from '@/session/data/contracts'

function supportsExplicitReasoningEffortReset(
  snapshot: ResolvedModelCapabilitySnapshot | undefined
): boolean {
  return Boolean(
    snapshot &&
    snapshot.supportsReasoningEffort &&
    !snapshot.reasoningPortrait?.budgetExclusiveWithEffort &&
    normalizeReasoningEffort(snapshot.reasoningPortrait, snapshot.reasoningEffortDefault) ===
      undefined
  )
}

function normalizeTopP(value: unknown): number | undefined {
  const numeric = parseFiniteNumericValue(value)
  return numeric !== undefined && numeric >= 0.1 && numeric <= 1 ? numeric : undefined
}

function parsePersistedJson<T>(value: string | null): T | undefined {
  if (!value) {
    return undefined
  }
  try {
    return JSON.parse(value) as T
  } catch {
    return undefined
  }
}

export function mapPersistedGenerationPatch(
  providerSettings: ProviderModelResolutionPort,
  sessionRow: PersistedSessionGenerationRow,
  capabilitySnapshot?: ResolvedModelCapabilitySnapshot
): Partial<SessionGenerationSettings> {
  const patch: Partial<SessionGenerationSettings> = {}
  const snapshot =
    capabilitySnapshot ??
    providerSettings.getCapabilitySnapshot({
      providerId: sessionRow.provider_id,
      modelId: sessionRow.model_id
    })
  if (snapshot.reasoningPortrait?.budgetExclusiveWithEffort) {
    patch.thinkingBudget = undefined
    patch.reasoningEffort = undefined
  }

  if (sessionRow.system_prompt !== null) {
    patch.systemPrompt = sessionRow.system_prompt
  }
  if (sessionRow.temperature !== null) {
    patch.temperature = sessionRow.temperature
  }
  if (sessionRow.top_p !== null) {
    patch.topP = sessionRow.top_p
  }
  if (sessionRow.context_length !== null) {
    patch.contextLength = sessionRow.context_length
  }
  if (sessionRow.max_tokens !== null) {
    patch.maxTokens = sessionRow.max_tokens
  }
  if (sessionRow.timeout_ms !== null) {
    patch.timeout = sessionRow.timeout_ms
  }
  if (sessionRow.thinking_budget !== null) {
    patch.thinkingBudget = normalizeLegacyThinkingBudgetValue(sessionRow.thinking_budget)
  }
  if (sessionRow.reasoning_effort === PERSISTED_REASONING_EFFORT_RESET) {
    patch.reasoningEffort = undefined
  } else if (
    sessionRow.reasoning_effort !== null &&
    isReasoningEffort(sessionRow.reasoning_effort)
  ) {
    patch.reasoningEffort = sessionRow.reasoning_effort
  }
  if (sessionRow.reasoning_visibility !== null) {
    const reasoningVisibility = normalizeReasoningVisibility(
      snapshot.identity.providerId,
      snapshot.reasoningPortrait,
      sessionRow.reasoning_visibility
    )
    if (reasoningVisibility) {
      patch.reasoningVisibility = reasoningVisibility
    }
  }
  if (sessionRow.verbosity !== null) {
    patch.verbosity = sessionRow.verbosity
  }
  const imageGeneration = normalizeImageGenerationOptions(
    parsePersistedJson(sessionRow.image_generation_options_json)
  )
  if (imageGeneration) {
    patch.imageGeneration = imageGeneration
  }
  const videoGeneration = normalizeVideoGenerationOptions(
    parsePersistedJson(sessionRow.video_generation_options_json)
  )
  if (videoGeneration) {
    patch.videoGeneration = videoGeneration
  }

  return patch
}

export type GenerationSettingsFieldAcceptance = {
  contextLength?: boolean
  maxTokens?: boolean
}

export function buildPersistedGenerationSettingsPatch(
  requestedPatch: Partial<SessionGenerationSettings>,
  sanitized: SessionGenerationSettings,
  capabilitySnapshot?: ResolvedModelCapabilitySnapshot,
  accepted?: GenerationSettingsFieldAcceptance
): PersistedSessionGenerationSettings {
  const patch: PersistedSessionGenerationSettings = {}

  if (Object.prototype.hasOwnProperty.call(requestedPatch, 'systemPrompt')) {
    patch.systemPrompt = sanitized.systemPrompt
  }
  if (Object.prototype.hasOwnProperty.call(requestedPatch, 'temperature')) {
    patch.temperature = sanitized.temperature
  }
  if (Object.prototype.hasOwnProperty.call(requestedPatch, 'topP')) {
    patch.topP = sanitized.topP
  }
  const requestedContextLength = Object.prototype.hasOwnProperty.call(
    requestedPatch,
    'contextLength'
  )
    ? toValidNonNegativeInteger(parseFiniteNumericValue(requestedPatch.contextLength))
    : undefined
  if (
    requestedContextLength !== undefined &&
    requestedContextLength > 0 &&
    (accepted
      ? accepted.contextLength === true
      : sanitized.contextLength === requestedContextLength)
  ) {
    patch.contextLength = sanitized.contextLength
  }
  const requestedMaxTokens = Object.prototype.hasOwnProperty.call(requestedPatch, 'maxTokens')
    ? toValidNonNegativeInteger(parseFiniteNumericValue(requestedPatch.maxTokens))
    : undefined
  if (
    requestedMaxTokens !== undefined &&
    (accepted ? accepted.maxTokens === true : sanitized.maxTokens === requestedMaxTokens)
  ) {
    patch.maxTokens = sanitized.maxTokens
  }
  if (Object.prototype.hasOwnProperty.call(requestedPatch, 'timeout')) {
    patch.timeout = sanitized.timeout
  }
  const hasThinkingBudget = Object.prototype.hasOwnProperty.call(requestedPatch, 'thinkingBudget')
  const hasReasoningEffort = Object.prototype.hasOwnProperty.call(requestedPatch, 'reasoningEffort')
  if (hasThinkingBudget || hasReasoningEffort) {
    const persistPair =
      !capabilitySnapshot ||
      Boolean(capabilitySnapshot.reasoningPortrait?.budgetExclusiveWithEffort)
    if (hasThinkingBudget || persistPair) {
      patch.thinkingBudget = sanitized.thinkingBudget
    }
    if (hasReasoningEffort || persistPair) {
      const explicitEffortReset =
        hasReasoningEffort &&
        requestedPatch.reasoningEffort === undefined &&
        sanitized.reasoningEffort === undefined &&
        supportsExplicitReasoningEffortReset(capabilitySnapshot)
      patch.reasoningEffort = explicitEffortReset
        ? PERSISTED_REASONING_EFFORT_RESET
        : sanitized.reasoningEffort
    }
  }
  if (Object.prototype.hasOwnProperty.call(requestedPatch, 'reasoningVisibility')) {
    patch.reasoningVisibility = sanitized.reasoningVisibility
  }
  if (Object.prototype.hasOwnProperty.call(requestedPatch, 'verbosity')) {
    patch.verbosity = sanitized.verbosity
  }
  if (Object.prototype.hasOwnProperty.call(requestedPatch, 'imageGeneration')) {
    patch.imageGeneration = sanitized.imageGeneration
  }
  if (Object.prototype.hasOwnProperty.call(requestedPatch, 'videoGeneration')) {
    patch.videoGeneration = sanitized.videoGeneration
  }

  return patch
}

export function buildPersistedGenerationSettingsReplacement(
  settings: SessionGenerationSettings,
  requestedPatch?: Partial<SessionGenerationSettings>,
  capabilitySnapshot?: ResolvedModelCapabilitySnapshot,
  accepted?: GenerationSettingsFieldAcceptance
): PersistedSessionGenerationSettings {
  const requestedContextLength = toValidNonNegativeInteger(
    parseFiniteNumericValue(requestedPatch?.contextLength)
  )
  const requestedMaxTokens = Object.prototype.hasOwnProperty.call(requestedPatch ?? {}, 'maxTokens')
    ? toValidNonNegativeInteger(parseFiniteNumericValue(requestedPatch?.maxTokens))
    : undefined
  const acceptedContextLength = accepted
    ? accepted.contextLength === true
    : requestedContextLength !== undefined &&
      requestedContextLength > 0 &&
      settings.contextLength === requestedContextLength
  const acceptedMaxTokens = accepted
    ? accepted.maxTokens === true
    : requestedMaxTokens !== undefined && settings.maxTokens === requestedMaxTokens
  const explicitEffortReset = Boolean(
    requestedPatch &&
    Object.prototype.hasOwnProperty.call(requestedPatch, 'reasoningEffort') &&
    requestedPatch.reasoningEffort === undefined &&
    settings.reasoningEffort === undefined &&
    supportsExplicitReasoningEffortReset(capabilitySnapshot)
  )
  return {
    systemPrompt: settings.systemPrompt,
    temperature: settings.temperature,
    topP: settings.topP,
    contextLength: acceptedContextLength ? settings.contextLength : undefined,
    maxTokens: acceptedMaxTokens ? settings.maxTokens : undefined,
    timeout: settings.timeout,
    thinkingBudget: settings.thinkingBudget,
    reasoningEffort: explicitEffortReset
      ? PERSISTED_REASONING_EFFORT_RESET
      : settings.reasoningEffort,
    reasoningVisibility: settings.reasoningVisibility,
    verbosity: settings.verbosity,
    imageGeneration: settings.imageGeneration,
    videoGeneration: settings.videoGeneration
  }
}

async function buildDefaultGenerationSettings(
  providerSettings: ProviderModelResolutionPort,
  promptSettings: PromptSettingsPort,
  providerId: string,
  modelId: string,
  context: ProviderModelRuntimeFacts = resolveProviderModelRuntimeFacts(
    providerSettings,
    providerId,
    modelId
  )
): Promise<SessionGenerationSettings> {
  const { modelConfig, capabilitySnapshot: snapshot } = context
  const portrait = snapshot.reasoningPortrait
  const capabilityProviderId = snapshot.identity.providerId
  const anthropicReasoningToggle = hasAnthropicReasoningToggle(capabilityProviderId, portrait)
  const anthropicReasoningEnabled = anthropicReasoningToggle
    ? getReasoningEffectiveEnabledForProvider(capabilityProviderId, portrait, {
        reasoning: modelConfig.reasoning,
        reasoningEffort: modelConfig.reasoningEffort
      })
    : true
  const defaultSystemPrompt = await promptSettings.getDefaultSystemPrompt()
  const { contextLength, maxTokens } = resolveModelTokenLimits(
    toValidNonNegativeInteger(modelConfig.contextLength),
    toValidNonNegativeInteger(modelConfig.maxTokens)
  )
  const timeoutDefault = toValidNonNegativeInteger(modelConfig.timeout) ?? DEFAULT_MODEL_TIMEOUT
  const topPDefault = normalizeTopP(modelConfig.topP)

  const defaults: SessionGenerationSettings = {
    systemPrompt: defaultSystemPrompt ?? '',
    temperature:
      (snapshot.requestPolicy.temperature.mode === 'fixed'
        ? snapshot.requestPolicy.temperature.value
        : undefined) ??
      parseFiniteNumericValue(modelConfig.temperature) ??
      0.7,
    ...(topPDefault === undefined ? {} : { topP: topPDefault }),
    contextLength,
    timeout:
      timeoutDefault >= MODEL_TIMEOUT_MIN_MS && timeoutDefault <= MODEL_TIMEOUT_MAX_MS
        ? timeoutDefault
        : DEFAULT_MODEL_TIMEOUT,
    maxTokens: capAgentRequestMaxTokens(maxTokens, contextLength)
  }

  if (snapshot.mediaSettings.image) {
    const imageGeneration = normalizeImageGenerationOptions(modelConfig.imageGeneration)
    if (imageGeneration) {
      defaults.imageGeneration = imageGeneration
    }
  }

  if (snapshot.mediaSettings.video) {
    const videoGeneration = normalizeVideoGenerationOptions(modelConfig.videoGeneration)
    if (videoGeneration) {
      defaults.videoGeneration = videoGeneration
    }
  }

  if (snapshot.supportsReasoning) {
    const defaultBudget = normalizeLegacyThinkingBudgetValue(
      modelConfig.thinkingBudget ??
        (portrait?.budgetExclusiveWithEffort ? undefined : snapshot.thinkingBudgetRange.default)
    )
    if (defaultBudget !== undefined) {
      defaults.thinkingBudget = defaultBudget
    }
  }

  if (
    snapshot.supportsReasoningEffort &&
    (!anthropicReasoningToggle || anthropicReasoningEnabled)
  ) {
    const rawEffort =
      modelConfig.reasoningEffort ??
      (portrait?.budgetExclusiveWithEffort ? undefined : snapshot.reasoningEffortDefault)
    const normalizedEffort = normalizeReasoningEffort(portrait, rawEffort)
    if (normalizedEffort) {
      defaults.reasoningEffort = normalizedEffort
    }
  }

  if (anthropicReasoningToggle && anthropicReasoningEnabled) {
    const rawVisibility = modelConfig.reasoningVisibility ?? portrait?.visibility
    const normalizedVisibility = normalizeReasoningVisibility(
      capabilityProviderId,
      portrait,
      rawVisibility
    )
    if (normalizedVisibility) {
      defaults.reasoningVisibility = normalizedVisibility
    }
  }

  if (snapshot.supportsVerbosity) {
    const rawVerbosity = modelConfig.verbosity ?? snapshot.verbosityDefault
    const normalizedVerbosity = normalizeVerbosity(portrait, rawVerbosity)
    if (normalizedVerbosity) {
      defaults.verbosity = normalizedVerbosity
    }
  }

  return defaults
}

export async function sanitizeGenerationSettings(
  providerSettings: ProviderModelResolutionPort,
  promptSettings: PromptSettingsPort,
  providerId: string,
  modelId: string,
  patch: Partial<SessionGenerationSettings>,
  baseSettings?: SessionGenerationSettings,
  capabilityContext: ProviderModelRuntimeFacts = resolveProviderModelRuntimeFacts(
    providerSettings,
    providerId,
    modelId
  ),
  options: {
    baseMaxTokensExplicit?: boolean
    accepted?: GenerationSettingsFieldAcceptance
  } = {}
): Promise<SessionGenerationSettings> {
  assertProviderModelRuntimeFacts(capabilityContext, providerId, modelId)
  const { modelConfig, capabilitySnapshot: snapshot } = capabilityContext
  const portrait = snapshot.reasoningPortrait
  const capabilityProviderId = snapshot.identity.providerId
  const anthropicReasoningToggle = hasAnthropicReasoningToggle(capabilityProviderId, portrait)
  const anthropicReasoningEnabled = anthropicReasoningToggle
    ? getReasoningEffectiveEnabledForProvider(capabilityProviderId, portrait, {
        reasoning: modelConfig.reasoning,
        reasoningEffort: modelConfig.reasoningEffort
      })
    : true
  const base = baseSettings
    ? { ...baseSettings }
    : await buildDefaultGenerationSettings(
        providerSettings,
        promptSettings,
        providerId,
        modelId,
        capabilityContext
      )
  const next: SessionGenerationSettings = { ...base }

  if (Object.prototype.hasOwnProperty.call(patch, 'systemPrompt')) {
    next.systemPrompt =
      typeof patch.systemPrompt === 'string' ? patch.systemPrompt : base.systemPrompt
  }

  if (Object.prototype.hasOwnProperty.call(patch, 'temperature')) {
    const numeric = parseFiniteNumericValue(patch.temperature)
    if (numeric !== undefined) {
      next.temperature = numeric
    }
  }

  if (Object.prototype.hasOwnProperty.call(patch, 'topP')) {
    const normalizedTopP = normalizeTopP(patch.topP)
    if (normalizedTopP !== undefined) {
      next.topP = normalizedTopP
    } else {
      delete next.topP
    }
  }

  if (Object.prototype.hasOwnProperty.call(patch, 'timeout')) {
    const error = validateGenerationNumericField('timeout', patch.timeout)
    const numeric = toValidNonNegativeInteger(parseFiniteNumericValue(patch.timeout))
    if (!error && numeric !== undefined) {
      next.timeout = numeric
    }
  }

  const parsedContextLength = parseFiniteNumericValue(patch.contextLength)
  const parsedMaxTokens = parseFiniteNumericValue(patch.maxTokens)
  const patchHasContextLength = Object.prototype.hasOwnProperty.call(patch, 'contextLength')
  const patchHasMaxTokens = Object.prototype.hasOwnProperty.call(patch, 'maxTokens')
  const parsedContextLengthValue = patchHasContextLength
    ? toValidNonNegativeInteger(parsedContextLength)
    : undefined
  const parsedMaxTokensValue = patchHasMaxTokens
    ? toValidNonNegativeInteger(parsedMaxTokens)
    : undefined

  const baseMaxTokensExplicit = options.baseMaxTokensExplicit ?? baseSettings !== undefined

  if (
    patchHasContextLength &&
    !patchHasMaxTokens &&
    parsedContextLengthValue !== undefined &&
    parsedContextLengthValue > 0 &&
    !baseMaxTokensExplicit
  ) {
    const modelOutputLimit =
      modelConfig.derivedMaxTokens === true ? DEFAULT_MODEL_MAX_TOKENS : modelConfig.maxTokens
    next.maxTokens = capAgentRequestMaxTokens(modelOutputLimit, parsedContextLengthValue)
  }

  const nextContextReference =
    parsedContextLengthValue !== undefined ? parsedContextLengthValue : next.contextLength
  const nextMaxTokensReference =
    parsedMaxTokensValue !== undefined ? parsedMaxTokensValue : next.maxTokens

  if (patchHasContextLength) {
    const error = validateGenerationNumericField('contextLength', patch.contextLength, {
      maxTokens: nextMaxTokensReference
    })
    const numeric = toValidNonNegativeInteger(parsedContextLength)
    if (!error && numeric !== undefined) {
      next.contextLength = numeric
      if (options.accepted) options.accepted.contextLength = true
    }
  }

  if (patchHasMaxTokens) {
    const error = validateGenerationNumericField('maxTokens', patch.maxTokens, {
      contextLength: nextContextReference
    })
    const numeric = toValidNonNegativeInteger(parsedMaxTokens)
    if (!error && numeric !== undefined) {
      next.maxTokens = numeric
      if (options.accepted) options.accepted.maxTokens = true
    }
  }

  if (
    snapshot.supportsReasoning &&
    (!portrait?.budgetExclusiveWithEffort || hasThinkingBudgetSupport(portrait))
  ) {
    if (Object.prototype.hasOwnProperty.call(patch, 'thinkingBudget')) {
      const raw = patch.thinkingBudget
      if (raw === undefined) {
        delete next.thinkingBudget
      } else if (!validateGenerationNumericField('thinkingBudget', raw)) {
        const numeric = toValidNonNegativeInteger(raw)
        if (numeric !== undefined) {
          next.thinkingBudget = numeric
          if (portrait?.budgetExclusiveWithEffort && patch.reasoningEffort === undefined) {
            delete next.reasoningEffort
          }
        }
      }
    }
  } else {
    delete next.thinkingBudget
  }

  if (
    snapshot.supportsReasoningEffort &&
    (!anthropicReasoningToggle || anthropicReasoningEnabled)
  ) {
    const fromPatch = Object.prototype.hasOwnProperty.call(patch, 'reasoningEffort')
      ? patch.reasoningEffort
      : next.reasoningEffort
    const defaultEffort = portrait?.budgetExclusiveWithEffort
      ? undefined
      : snapshot.reasoningEffortDefault
    const normalizedEffort =
      normalizeReasoningEffort(portrait, fromPatch) ??
      normalizeReasoningEffort(portrait, defaultEffort)
    if (normalizedEffort) {
      next.reasoningEffort = normalizedEffort
      if (portrait?.budgetExclusiveWithEffort) delete next.thinkingBudget
    } else {
      delete next.reasoningEffort
    }
  } else {
    delete next.reasoningEffort
  }

  if (anthropicReasoningToggle && anthropicReasoningEnabled) {
    const fromPatch = Object.prototype.hasOwnProperty.call(patch, 'reasoningVisibility')
      ? patch.reasoningVisibility
      : next.reasoningVisibility
    const defaultVisibility = normalizeReasoningVisibility(
      capabilityProviderId,
      portrait,
      modelConfig.reasoningVisibility ?? portrait?.visibility
    )
    const normalizedVisibility =
      normalizeReasoningVisibility(capabilityProviderId, portrait, fromPatch) ?? defaultVisibility
    if (normalizedVisibility) {
      next.reasoningVisibility = normalizedVisibility
    } else {
      delete next.reasoningVisibility
    }
  } else {
    delete next.reasoningVisibility
  }

  if (snapshot.supportsVerbosity) {
    const fromPatch = Object.prototype.hasOwnProperty.call(patch, 'verbosity')
      ? patch.verbosity
      : next.verbosity
    const defaultVerbosity = snapshot.verbosityDefault
    const normalizedVerbosity =
      normalizeVerbosity(portrait, fromPatch) ?? normalizeVerbosity(portrait, defaultVerbosity)
    if (normalizedVerbosity) {
      next.verbosity = normalizedVerbosity
    } else {
      delete next.verbosity
    }
  } else {
    delete next.verbosity
  }

  if (snapshot.mediaSettings.image) {
    if (Object.prototype.hasOwnProperty.call(patch, 'imageGeneration')) {
      const imageGeneration = normalizeImageGenerationOptions(patch.imageGeneration)
      if (imageGeneration) {
        next.imageGeneration = imageGeneration
      } else {
        delete next.imageGeneration
      }
    } else {
      const imageGeneration = normalizeImageGenerationOptions(next.imageGeneration)
      if (imageGeneration) {
        next.imageGeneration = imageGeneration
      } else {
        delete next.imageGeneration
      }
    }
  } else {
    delete next.imageGeneration
  }

  if (snapshot.mediaSettings.video) {
    if (Object.prototype.hasOwnProperty.call(patch, 'videoGeneration')) {
      const videoGeneration = normalizeVideoGenerationOptions(patch.videoGeneration)
      if (videoGeneration) {
        next.videoGeneration = videoGeneration
      } else {
        delete next.videoGeneration
      }
    } else {
      const videoGeneration = normalizeVideoGenerationOptions(next.videoGeneration)
      if (videoGeneration) {
        next.videoGeneration = videoGeneration
      } else {
        delete next.videoGeneration
      }
    }
  } else {
    delete next.videoGeneration
  }

  if (snapshot.requestPolicy.temperature.mode === 'fixed') {
    next.temperature = snapshot.requestPolicy.temperature.value
  }

  return next
}

function normalizeReasoningEffort(
  portrait: ReasoningPortrait | null,
  value: unknown
): SessionGenerationSettings['reasoningEffort'] | undefined {
  if (!isReasoningEffort(value)) {
    return undefined
  }
  return normalizeReasoningEffortValue(portrait, value)
}

function normalizeReasoningVisibility(
  capabilityProviderId: string,
  portrait: ReasoningPortrait | null,
  value: unknown
): SessionGenerationSettings['reasoningVisibility'] | undefined {
  if (hasAnthropicReasoningToggle(capabilityProviderId, portrait)) {
    return normalizeAnthropicReasoningVisibilityValue(value) ?? 'omitted'
  }

  return normalizeReasoningVisibilityValue(value)
}

function normalizeVerbosity(
  portrait: ReasoningPortrait | null,
  value: unknown
): SessionGenerationSettings['verbosity'] | undefined {
  if (!isVerbosity(value)) {
    return undefined
  }
  const normalizedValue = value

  const options = portrait?.verbosityOptions?.filter(isVerbosity)
  if (!options || options.length === 0) {
    return normalizedValue
  }

  if (options.includes(normalizedValue)) {
    return normalizedValue
  }

  const defaultVerbosity = portrait?.verbosity
  if (defaultVerbosity && isVerbosity(defaultVerbosity) && options.includes(defaultVerbosity)) {
    return defaultVerbosity
  }

  return undefined
}

export async function resolveSessionGenerationSettings(
  dependencies: {
    providerSettings: ProviderModelResolutionPort
    promptSettings: PromptSettingsPort
    state?: Pick<
      import('@shared/types/agent-interface').DeepChatSessionState,
      'providerId' | 'modelId'
    >
    cached?: SessionGenerationSettings
    readPersisted(): PersistedSessionGenerationRow | undefined
  },
  sessionId: string,
  providedProviderModelFacts?: ProviderModelRuntimeFacts
): Promise<SessionGenerationSettings> {
  const state = dependencies.state
  let dbSession: PersistedSessionGenerationRow | undefined
  if (providedProviderModelFacts) {
    dbSession = state ? undefined : dependencies.readPersisted()
    const expectedProviderId = state?.providerId ?? dbSession?.provider_id
    const expectedModelId = state?.modelId ?? dbSession?.model_id
    if (!expectedProviderId || !expectedModelId) {
      throw new Error(`Session ${sessionId} not found`)
    }
    assertProviderModelRuntimeFacts(providedProviderModelFacts, expectedProviderId, expectedModelId)
  }
  const cached = dependencies.cached
  if (cached) {
    return { ...cached }
  }

  dbSession ??= dependencies.readPersisted()
  const providerId = state?.providerId ?? dbSession?.provider_id
  const modelId = state?.modelId ?? dbSession?.model_id

  if (!providerId || !modelId) {
    throw new Error(`Session ${sessionId} not found`)
  }

  const providerModelFacts =
    providedProviderModelFacts ??
    resolveProviderModelRuntimeFacts(dependencies.providerSettings, providerId, modelId)
  const persistedPatch = dbSession
    ? mapPersistedGenerationPatch(
        dependencies.providerSettings,
        dbSession,
        providerModelFacts.capabilitySnapshot
      )
    : {}
  const sanitized = await sanitizeGenerationSettings(
    dependencies.providerSettings,
    dependencies.promptSettings,
    providerId,
    modelId,
    persistedPatch,
    undefined,
    providerModelFacts
  )
  return { ...sanitized }
}

export async function resolveForkSessionGenerationSettings(
  dependencies: {
    providerSettings: ProviderModelResolutionPort
    promptSettings: PromptSettingsPort
    readPersisted(): PersistedSessionGenerationRow | undefined
  },
  sessionId: string
): Promise<Partial<SessionGenerationSettings> | null> {
  const dbSession = dependencies.readPersisted()
  if (!dbSession) {
    return null
  }

  const providerModelFacts = resolveProviderModelRuntimeFacts(
    dependencies.providerSettings,
    dbSession.provider_id,
    dbSession.model_id
  )
  const settings = await resolveSessionGenerationSettings(
    {
      providerSettings: dependencies.providerSettings,
      promptSettings: dependencies.promptSettings,
      readPersisted: () => dbSession
    },
    sessionId,
    providerModelFacts
  )
  const copyReasoningEffort =
    settings.reasoningEffort !== undefined ||
    dbSession.reasoning_effort === PERSISTED_REASONING_EFFORT_RESET ||
    Boolean(providerModelFacts.capabilitySnapshot.reasoningPortrait?.budgetExclusiveWithEffort)

  return {
    ...settings,
    thinkingBudget: settings.thinkingBudget,
    ...(copyReasoningEffort ? { reasoningEffort: settings.reasoningEffort } : {})
  }
}

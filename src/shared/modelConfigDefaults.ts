export const DEFAULT_MODEL_CONTEXT_LENGTH = 1_000_000
export const DEFAULT_MODEL_MAX_TOKENS = 32_000
export const AGENT_REQUEST_MAX_OUTPUT_TOKENS_CAP = 131_072
export const MODEL_TIMEOUT_MIN_MS = 1000
export const MODEL_TIMEOUT_MAX_MS = 3600000
export const DEFAULT_MODEL_TIMEOUT = 600000
export const DERIVED_MODEL_MAX_TOKENS_CAP = 32000
export const DEFAULT_MODEL_VISION = false
export const DEFAULT_MODEL_SPEECH_RECOGNITION = false
export const DEFAULT_MODEL_FUNCTION_CALL = true
export const DEFAULT_MODEL_REASONING = false

export const DEFAULT_MODEL_CAPABILITY_FALLBACKS = Object.freeze({
  contextLength: DEFAULT_MODEL_CONTEXT_LENGTH,
  vision: DEFAULT_MODEL_VISION,
  speechRecognition: DEFAULT_MODEL_SPEECH_RECOGNITION,
  functionCall: DEFAULT_MODEL_FUNCTION_CALL,
  reasoning: DEFAULT_MODEL_REASONING
})

const validLimit = (value?: number | null): value is number =>
  typeof value === 'number' && Number.isFinite(value) && value >= 1

// Only provider and catalog values are capped. User settings can exceed this limit.
export const resolveDerivedModelMaxTokens = (value?: number | null): number | undefined =>
  validLimit(value) ? Math.min(value, DERIVED_MODEL_MAX_TOKENS_CAP) : undefined

export function resolveModelTokenLimits(context?: number | null, output?: number | null) {
  const contextLength = validLimit(context) ? context : DEFAULT_MODEL_CONTEXT_LENGTH
  const maxTokens = validLimit(output)
    ? output
    : Math.max(1, Math.min(DEFAULT_MODEL_MAX_TOKENS, Math.floor(contextLength / 2)))
  return { contextLength, maxTokens }
}

export const resolveModelVision = (value: boolean | undefined | null): boolean =>
  value ?? DEFAULT_MODEL_VISION

export const resolveModelFunctionCall = (value: boolean | undefined | null): boolean =>
  value ?? DEFAULT_MODEL_FUNCTION_CALL

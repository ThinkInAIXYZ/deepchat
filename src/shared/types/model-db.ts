import { isToolMode, type ToolMode } from '../toolMode'

export const REASONING_EFFORT_VALUES = [
  'none',
  'minimal',
  'low',
  'medium',
  'high',
  'xhigh',
  'max'
] as const
export type ReasoningEffort = (typeof REASONING_EFFORT_VALUES)[number]
const REASONING_EFFORT_SET = new Set<string>(REASONING_EFFORT_VALUES)

export const DEFAULT_REASONING_EFFORT_OPTIONS: ReasoningEffort[] = [
  'minimal',
  'low',
  'medium',
  'high'
]

export const VERBOSITY_VALUES = ['low', 'medium', 'high'] as const
export type Verbosity = (typeof VERBOSITY_VALUES)[number]
const VERBOSITY_SET = new Set<string>(VERBOSITY_VALUES)

export const REASONING_MODE_VALUES = ['budget', 'effort', 'level', 'fixed', 'mixed'] as const
export type ReasoningMode = (typeof REASONING_MODE_VALUES)[number]
const REASONING_MODE_SET = new Set<string>(REASONING_MODE_VALUES)

export const REASONING_VISIBILITY_VALUES = [
  'hidden',
  'summary',
  'full',
  'mixed',
  'omitted',
  'summarized'
] as const
export const ANTHROPIC_REASONING_VISIBILITY_VALUES = ['omitted', 'summarized'] as const
export type ReasoningVisibility = (typeof REASONING_VISIBILITY_VALUES)[number]
const REASONING_VISIBILITY_SET = new Set<string>(REASONING_VISIBILITY_VALUES)
export type AnthropicReasoningVisibility = (typeof ANTHROPIC_REASONING_VISIBILITY_VALUES)[number]

export interface ProviderModelReasoning {
  supported?: boolean
  default?: boolean
  budget?: {
    default?: number
    min?: number
    max?: number
  }
  effort?: ReasoningEffort
  verbosity?: Verbosity
}

export interface ProviderModelReasoningBudget {
  default?: number
  min?: number
  max?: number
  auto?: number
  off?: number
  unit?: string
}

export interface ProviderModelExtraReasoning {
  supported?: boolean
  default_enabled?: boolean
  mode?: ReasoningMode
  budget?: ProviderModelReasoningBudget
  budget_exclusive_with_effort?: boolean
  effort?: ReasoningEffort
  effort_options?: ReasoningEffort[]
  verbosity?: Verbosity
  verbosity_options?: Verbosity[]
  level?: string
  level_options?: string[]
  interleaved?: boolean
  summaries?: boolean
  visibility?: ReasoningVisibility
  continuation?: string[]
  notes?: string[]
}

export interface ProviderModelExtraCapabilities {
  reasoning?: ProviderModelExtraReasoning
}

export interface ProviderModelSearch {
  supported?: boolean
  default?: boolean
  forced_search?: boolean
  search_strategy?: string
}

export interface ProviderModel {
  id: string
  name?: string
  display_name?: string
  modalities?: {
    input?: string[]
    output?: string[]
  }
  limit?: {
    context?: number
    output?: number
  }
  temperature?: boolean
  tool_call?: boolean
  default_tool_mode?: ToolMode
  reasoning?: ProviderModelReasoning
  extra_capabilities?: ProviderModelExtraCapabilities
  search?: ProviderModelSearch
  attachment?: boolean
  open_weights?: boolean
  knowledge?: string
  release_date?: string
  last_updated?: string
  type?: 'chat' | 'embedding' | 'rerank' | 'imageGeneration' | 'videoGeneration' | 'tts'
}

export interface ProviderEntry {
  id: string
  name?: string
  display_name?: string
  api?: string
  doc?: string
  env?: string[]
  models: ProviderModel[]
}

export interface ProviderAggregate {
  updated_at?: string
  providers: Record<string, ProviderEntry>
}

export type ReasoningPortrait = {
  supported?: boolean
  defaultEnabled?: boolean
  mode?: ReasoningMode
  budgetExclusiveWithEffort?: boolean
  budget?: {
    default?: number
    min?: number
    max?: number
    auto?: number
    off?: number
    unit?: string
  }
  effort?: ReasoningEffort
  effortOptions?: ReasoningEffort[]
  verbosity?: Verbosity
  verbosityOptions?: Verbosity[]
  level?: string
  levelOptions?: string[]
  interleaved?: boolean
  summaries?: boolean
  visibility?: ReasoningVisibility
  continuation?: string[]
  notes?: string[]
}

export type ReasoningControlMode = 'unsupported' | 'toggle' | 'indicator'

export const isReasoningEffort = (value: unknown): value is ReasoningEffort =>
  typeof value === 'string' && REASONING_EFFORT_SET.has(value)

export const getReasoningEffortOptions = (
  portrait: ReasoningPortrait | null | undefined
): ReasoningEffort[] => {
  if (!portrait || portrait.mode === 'budget' || portrait.mode === 'fixed') return []
  if (portrait.mode === 'level') return portrait.levelOptions?.filter(isReasoningEffort) ?? []

  const options = portrait.effortOptions?.filter(isReasoningEffort)
  if (options?.length) return options
  if (portrait.mode === 'mixed' || !isReasoningEffort(portrait.effort)) return []

  return DEFAULT_REASONING_EFFORT_OPTIONS.includes(portrait.effort)
    ? [...DEFAULT_REASONING_EFFORT_OPTIONS]
    : [portrait.effort]
}

export const getReasoningEffortDefault = (
  portrait: ReasoningPortrait | null | undefined
): ReasoningEffort | undefined => {
  const value = portrait?.mode === 'level' ? portrait.level : portrait?.effort
  return isReasoningEffort(value) ? value : undefined
}

export const hasThinkingBudgetSupport = (portrait: ReasoningPortrait | null | undefined): boolean =>
  Boolean(
    portrait &&
      (portrait.mode !== 'effort' || portrait.budgetExclusiveWithEffort === true) &&
      portrait.mode !== 'level' &&
      portrait.mode !== 'fixed' &&
      portrait.budget &&
      (portrait.budget.default !== undefined ||
        portrait.budget.min !== undefined ||
        portrait.budget.max !== undefined ||
        portrait.budget.auto !== undefined ||
        portrait.budget.off !== undefined)
  )

export const isVerbosity = (value: unknown): value is Verbosity =>
  typeof value === 'string' && VERBOSITY_SET.has(value)

export const isReasoningVisibility = (value: unknown): value is ReasoningVisibility =>
  typeof value === 'string' && REASONING_VISIBILITY_SET.has(value)

export const normalizeReasoningVisibilityValue = (
  value: unknown
): ReasoningVisibility | undefined => {
  return isReasoningVisibility(value) ? value : undefined
}

export const normalizeAnthropicReasoningVisibilityValue = (
  value: unknown
): AnthropicReasoningVisibility | undefined => {
  switch (value) {
    case 'hidden':
    case 'omitted':
      return 'omitted'
    case 'summary':
    case 'summarized':
      return 'summarized'
    default:
      return undefined
  }
}

const canResolveReasoningEffortFromPortrait = (
  portrait: ReasoningPortrait | null | undefined
): boolean =>
  portrait?.mode !== 'budget' && portrait?.mode !== 'level' && portrait?.mode !== 'mixed'

export const normalizeReasoningEffortValue = (
  portrait: ReasoningPortrait | null | undefined,
  value: unknown
): ReasoningEffort | undefined => {
  if (!isReasoningEffort(value)) {
    return undefined
  }

  const options =
    portrait?.mode === 'level'
      ? getReasoningEffortOptions(portrait)
      : portrait?.effortOptions?.filter(isReasoningEffort)
  const defaultEffort = getReasoningEffortDefault(portrait)
  if (options && options.length > 0) {
    if (options.includes(value)) {
      return value
    }

    return defaultEffort && options.includes(defaultEffort) ? defaultEffort : undefined
  }

  if (portrait?.mode === 'level') return undefined

  if (canResolveReasoningEffortFromPortrait(portrait) && isReasoningEffort(portrait?.effort)) {
    return value === portrait.effort ? value : portrait.effort
  }

  return value
}

export const supportsReasoningCapability = (
  portrait: ReasoningPortrait | null | undefined
): boolean => portrait?.supported === true

export const getReasoningControlMode = (
  portrait: ReasoningPortrait | null | undefined
): ReasoningControlMode => {
  if (!supportsReasoningCapability(portrait)) {
    return 'unsupported'
  }

  return portrait?.mode === undefined || portrait.mode === 'budget' ? 'toggle' : 'indicator'
}

export const hasAnthropicReasoningToggle = (
  providerId: string | null | undefined,
  portrait: ReasoningPortrait | null | undefined
): boolean =>
  providerId?.trim().toLowerCase() === 'anthropic' &&
  supportsReasoningCapability(portrait) &&
  portrait?.mode === 'effort'

export const getReasoningControlModeForProvider = (
  providerId: string | null | undefined,
  portrait: ReasoningPortrait | null | undefined
): ReasoningControlMode => {
  if (hasAnthropicReasoningToggle(providerId, portrait)) {
    return 'toggle'
  }

  return getReasoningControlMode(portrait)
}

export const hasIndependentReasoningToggle = (
  portrait: ReasoningPortrait | null | undefined
): boolean => getReasoningControlMode(portrait) === 'toggle'

export const hasIndependentReasoningToggleForProvider = (
  providerId: string | null | undefined,
  portrait: ReasoningPortrait | null | undefined
): boolean => getReasoningControlModeForProvider(providerId, portrait) === 'toggle'

export const getReasoningEffectiveEnabled = (
  portrait: ReasoningPortrait | null | undefined,
  state: {
    reasoning?: boolean | null
    reasoningEffort?: unknown
  } = {}
): boolean => {
  if (!portrait) {
    return state.reasoning === true
  }

  if (!supportsReasoningCapability(portrait)) {
    return false
  }

  if (hasIndependentReasoningToggle(portrait)) {
    return state.reasoning ?? portrait.defaultEnabled ?? true
  }

  if (canResolveReasoningEffortFromPortrait(portrait)) {
    const resolvedEffort =
      normalizeReasoningEffortValue(portrait, state.reasoningEffort) ??
      normalizeReasoningEffortValue(portrait, portrait.effort)
    if (resolvedEffort === 'none') {
      return false
    }

    if (resolvedEffort !== undefined) {
      return true
    }
  }

  return portrait.defaultEnabled ?? true
}

export const getReasoningEffectiveEnabledForProvider = (
  providerId: string | null | undefined,
  portrait: ReasoningPortrait | null | undefined,
  state: {
    reasoning?: boolean | null
    reasoningEffort?: unknown
  } = {}
): boolean => {
  if (hasAnthropicReasoningToggle(providerId, portrait)) {
    return state.reasoning ?? portrait?.defaultEnabled ?? true
  }

  return getReasoningEffectiveEnabled(portrait, state)
}

export function isImageInputSupported(model: ProviderModel | undefined): boolean {
  if (!model || !model.modalities || !model.modalities.input) return false
  return model.modalities.input.includes('image')
}

const PROVIDER_ID_REGEX = /^[a-z0-9][a-z0-9-_]*$/
const MODEL_ID_REGEX = /^[a-zA-Z0-9][a-zA-Z0-9\-_.:/]*$/
export function isValidLowercaseProviderId(id: unknown): id is string {
  return (
    typeof id === 'string' && id.length > 0 && id === id.toLowerCase() && PROVIDER_ID_REGEX.test(id)
  )
}
export function isValidModelId(id: unknown): id is string {
  return typeof id === 'string' && id.length > 0 && MODEL_ID_REGEX.test(id)
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return !!v && typeof v === 'object' && !Array.isArray(v)
}
function getString(obj: Record<string, unknown>, key: string): string | undefined {
  const v = obj[key]
  return typeof v === 'string' ? v : undefined
}
function getBoolean(obj: Record<string, unknown>, key: string): boolean | undefined {
  const v = obj[key]
  return typeof v === 'boolean' ? v : undefined
}
function getNumber(obj: Record<string, unknown>, key: string): number | undefined {
  const v = obj[key]
  return typeof v === 'number' && Number.isFinite(v) ? v : undefined
}
function getStringArray(obj: Record<string, unknown>, key: string): string[] | undefined {
  const v = obj[key]
  if (!Array.isArray(v)) return undefined
  const arr = v.filter((x) => typeof x === 'string') as string[]
  return arr.length ? arr : []
}
type ModelTypeValue =
  'chat' | 'embedding' | 'rerank' | 'imageGeneration' | 'videoGeneration' | 'tts'

function getEffortValue(v: unknown): ReasoningEffort | undefined {
  return isReasoningEffort(v) ? v : undefined
}

function getVerbosityValue(v: unknown): Verbosity | undefined {
  return isVerbosity(v) ? v : undefined
}

function getReasoningModeValue(v: unknown): ReasoningMode | undefined {
  return typeof v === 'string' && REASONING_MODE_SET.has(v) ? (v as ReasoningMode) : undefined
}

function getReasoningVisibilityValue(v: unknown): ReasoningVisibility | undefined {
  return isReasoningVisibility(v) ? v : undefined
}

function getNonEmptyStringArray(obj: Record<string, unknown>, key: string): string[] | undefined {
  const values = getStringArray(obj, key)
  return values && values.length > 0 ? values : undefined
}

function getOptionalStringArray(value: unknown): string[] | undefined {
  if (typeof value === 'string') {
    const normalized = value.trim()
    return normalized ? [normalized] : undefined
  }
  if (!Array.isArray(value)) return undefined
  const values = value.filter((item) => typeof item === 'string' && item.trim()) as string[]
  return values.length > 0 ? values : undefined
}

function getReasoningBudget(obj: unknown):
  | {
      default?: number
      min?: number
      max?: number
      auto?: number
      off?: number
      unit?: string
    }
  | undefined {
  if (!isRecord(obj)) return undefined

  const budget: {
    default?: number
    min?: number
    max?: number
    auto?: number
    off?: number
    unit?: string
  } = {}

  const def = getNumber(obj, 'default')
  const min = getNumber(obj, 'min')
  const max = getNumber(obj, 'max')
  const auto = getNumber(obj, 'auto')
  const off = getNumber(obj, 'off')
  const unit = getString(obj, 'unit')

  if (typeof def === 'number') budget.default = def
  if (typeof min === 'number') budget.min = min
  if (typeof max === 'number') budget.max = max
  if (typeof auto === 'number') budget.auto = auto
  if (typeof off === 'number') budget.off = off
  if (unit) budget.unit = unit

  return Object.keys(budget).length > 0 ? budget : undefined
}

function getModelTypeValue(v: unknown): ModelTypeValue | undefined {
  if (typeof v !== 'string') return undefined

  switch (v) {
    case 'chat':
    case 'embedding':
    case 'rerank':
    case 'imageGeneration':
    case 'videoGeneration':
    case 'tts':
      return v
  }

  const normalized = v.toLowerCase().replace(/[_-]/g, '')
  switch (normalized) {
    case 'chat':
      return 'chat'
    case 'embedding':
      return 'embedding'
    case 'rerank':
      return 'rerank'
    case 'imagegeneration':
    case 'imagegen':
      return 'imageGeneration'
    case 'videogeneration':
    case 'videogen':
    case 'video':
      return 'videoGeneration'
    case 'tts':
      return 'tts'
    default:
      return undefined
  }
}

function getReasoning(obj: unknown): ProviderModel['reasoning'] {
  if (typeof obj === 'boolean') {
    return { supported: obj }
  }
  if (!isRecord(obj)) return undefined
  const supported = getBoolean(obj, 'supported')
  const defEnabled = getBoolean(obj, 'default')
  const rawBudget = getReasoningBudget((obj as Record<string, unknown>)['budget'])
  const budget =
    rawBudget &&
    (rawBudget.default !== undefined || rawBudget.min !== undefined || rawBudget.max !== undefined)
      ? {
          ...(rawBudget.default !== undefined ? { default: rawBudget.default } : {}),
          ...(rawBudget.min !== undefined ? { min: rawBudget.min } : {}),
          ...(rawBudget.max !== undefined ? { max: rawBudget.max } : {})
        }
      : undefined
  const effort = getEffortValue((obj as any)['effort'])
  const verbosity = getVerbosityValue((obj as any)['verbosity'])

  if (
    supported !== undefined ||
    defEnabled !== undefined ||
    budget !== undefined ||
    effort !== undefined ||
    verbosity !== undefined
  )
    return { supported, default: defEnabled, budget, effort, verbosity }
  return undefined
}

function getExtraReasoning(
  obj: unknown
): NonNullable<ProviderModel['extra_capabilities']>['reasoning'] {
  if (!isRecord(obj)) return undefined

  const supported = getBoolean(obj, 'supported')
  const default_enabled = getBoolean(obj, 'default_enabled')
  const mode = getReasoningModeValue(obj['mode'])
  const budget = getReasoningBudget(obj['budget'])
  const budget_exclusive_with_effort = getBoolean(obj, 'budget_exclusive_with_effort')
  const effort = getEffortValue(obj['effort'])
  const effort_options = getNonEmptyStringArray(obj, 'effort_options')?.filter(isReasoningEffort)
  const verbosity = getVerbosityValue(obj['verbosity'])
  const verbosity_options = getNonEmptyStringArray(obj, 'verbosity_options')?.filter(isVerbosity)
  const level = getString(obj, 'level')
  const level_options = getNonEmptyStringArray(obj, 'level_options')
  const interleaved = getBoolean(obj, 'interleaved')
  const summaries = getBoolean(obj, 'summaries')
  const visibility = getReasoningVisibilityValue(obj['visibility'])
  const continuation = getOptionalStringArray(obj['continuation'])
  const notes = getOptionalStringArray(obj['notes'])

  if (
    supported !== undefined ||
    default_enabled !== undefined ||
    mode !== undefined ||
    budget !== undefined ||
    budget_exclusive_with_effort !== undefined ||
    effort !== undefined ||
    effort_options !== undefined ||
    verbosity !== undefined ||
    verbosity_options !== undefined ||
    level !== undefined ||
    level_options !== undefined ||
    interleaved !== undefined ||
    summaries !== undefined ||
    visibility !== undefined ||
    continuation !== undefined ||
    notes !== undefined
  ) {
    return {
      supported,
      default_enabled,
      mode,
      budget,
      budget_exclusive_with_effort,
      effort,
      effort_options,
      verbosity,
      verbosity_options,
      level,
      level_options,
      interleaved,
      summaries,
      visibility,
      continuation,
      notes
    }
  }

  return undefined
}

function getExtraCapabilities(
  obj: unknown,
  reasoningOptions: unknown
): ProviderModel['extra_capabilities'] {
  let reasoning = isRecord(obj) ? getExtraReasoning(obj['reasoning']) : undefined
  if (
    !reasoning?.effort_options?.length &&
    (!reasoning?.mode || reasoning.mode === 'effort' || reasoning.mode === 'mixed') &&
    Array.isArray(reasoningOptions)
  ) {
    const options = reasoningOptions.flatMap((option) =>
      isRecord(option) && option.type === 'effort' && Array.isArray(option.values)
        ? option.values.filter(isReasoningEffort)
        : []
    )
    if (options.length) reasoning = { ...reasoning, effort_options: [...new Set(options)] }
  }
  if (Array.isArray(reasoningOptions)) {
    const options = reasoningOptions.filter(isRecord)
    const effort = options.find((option) => option.type === 'effort')
    const exclusive = options.some(
      (option) =>
        (option.type === 'budget' || option.type === 'budget_tokens') &&
        effort &&
        ((Array.isArray(effort.exclusive_with) && effort.exclusive_with.includes(option.type)) ||
          (Array.isArray(option.exclusive_with) && option.exclusive_with.includes('effort')))
    )
    if (exclusive) reasoning = { ...reasoning, budget_exclusive_with_effort: true }
  }
  if (reasoning) {
    return { reasoning }
  }
  return undefined
}

function getSearch(obj: unknown): ProviderModel['search'] {
  if (!isRecord(obj)) return undefined
  const supported = getBoolean(obj, 'supported')
  const defEnabled = getBoolean(obj, 'default')
  const forced_search = getBoolean(obj, 'forced_search')
  const search_strategy = getString(obj, 'search_strategy')
  if (
    supported !== undefined ||
    defEnabled !== undefined ||
    forced_search !== undefined ||
    search_strategy !== undefined
  ) {
    return { supported, default: defEnabled, forced_search, search_strategy }
  }
  return undefined
}

export function sanitizeAggregate(input: unknown): ProviderAggregate | null {
  if (!isRecord(input)) return null
  const providersRaw = (input as Record<string, unknown>)['providers']
  if (!isRecord(providersRaw)) return null

  const sanitizedProviders: Record<string, ProviderEntry> = {}

  for (const [key, rawProviderVal] of Object.entries(providersRaw)) {
    if (!isRecord(rawProviderVal)) continue
    const rawProvider = rawProviderVal as Record<string, unknown>

    const pid = getString(rawProvider, 'id') ?? key
    if (!isValidLowercaseProviderId(pid)) continue
    if (pid !== key) continue

    const modelsVal = rawProvider['models']
    if (!Array.isArray(modelsVal)) continue

    const sanitizedModels: ProviderModel[] = []
    for (const rmVal of modelsVal) {
      if (!isRecord(rmVal)) continue
      const rm = rmVal as Record<string, unknown>
      const mid = getString(rm, 'id')
      if (!isValidModelId(mid)) continue
      const rawDefaultToolMode = rm['default_tool_mode']
      const defaultToolMode = isToolMode(rawDefaultToolMode) ? rawDefaultToolMode : undefined

      let limit: ProviderModel['limit'] | undefined
      const rlimit = rm['limit']
      if (isRecord(rlimit)) {
        const ctx = getNumber(rlimit, 'context')
        const out = getNumber(rlimit, 'output')
        const lim: { context?: number; output?: number } = {}
        if (typeof ctx === 'number' && ctx >= 0) lim.context = ctx
        if (typeof out === 'number' && out >= 0) lim.output = out
        if (lim.context !== undefined || lim.output !== undefined) limit = lim
      }

      let modalities: ProviderModel['modalities'] | undefined
      const rmods = rm['modalities']
      if (isRecord(rmods)) {
        const inp = getStringArray(rmods, 'input')
        const out = getStringArray(rmods, 'output')
        if (inp || out) modalities = { input: inp, output: out }
      }

      const model: ProviderModel = {
        id: mid!,
        name: getString(rm, 'name'),
        display_name: getString(rm, 'display_name'),
        modalities,
        limit,
        temperature: getBoolean(rm, 'temperature'),
        tool_call: getBoolean(rm, 'tool_call'),
        default_tool_mode: defaultToolMode,
        reasoning: getReasoning(rm['reasoning']),
        extra_capabilities: getExtraCapabilities(rm['extra_capabilities'], rm['reasoning_options']),
        search: getSearch(rm['search']),
        attachment: getBoolean(rm, 'attachment'),
        open_weights: getBoolean(rm, 'open_weights'),
        knowledge: getString(rm, 'knowledge'),
        release_date: getString(rm, 'release_date'),
        last_updated: getString(rm, 'last_updated'),
        type: getModelTypeValue(rm['type'])
      }

      sanitizedModels.push(model)
    }

    if (sanitizedModels.length === 0) continue

    const envArr = getStringArray(rawProvider, 'env')

    const provider: ProviderEntry = {
      id: pid,
      name: getString(rawProvider, 'name'),
      display_name: getString(rawProvider, 'display_name'),
      api: getString(rawProvider, 'api'),
      doc: getString(rawProvider, 'doc'),
      env: envArr,
      models: sanitizedModels
    }

    sanitizedProviders[pid] = provider
  }

  const keys = Object.keys(sanitizedProviders)
  if (keys.length === 0) return null
  const updatedAt = getString(input, 'updated_at')
  return {
    providers: sanitizedProviders,
    ...(updatedAt && Number.isFinite(Date.parse(updatedAt)) ? { updated_at: updatedAt } : {})
  }
}

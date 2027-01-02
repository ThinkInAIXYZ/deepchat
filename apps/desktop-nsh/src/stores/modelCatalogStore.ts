import { computed, signal, Storage } from 'nsh'
import { DEFAULT_DISABLED_AGENT_TOOLS } from '@shared/agentTools'
import { dimDisabledTools } from '@shared/lib/nativeToolPreferences'
import { ModelType } from '@shared/model'
import {
  normalizeToolModeOverride,
  resolveToolMode,
  type ToolMode,
  type ToolModeOverride
} from '@shared/toolMode'
import type { AcpAuthChallenge, AcpAuthMethodView } from '@shared/types/acp'
import {
  getReasoningEffortDefault,
  getReasoningEffortOptions,
  hasThinkingBudgetSupport,
  isReasoningEffort,
  type ReasoningMode
} from '@shared/types/model-db'
import type { SessionGenerationSettings } from '@shared/types/agent-interface'
import type { MCPToolDefinition } from '@shared/types/mcp'
import {
  coreStatus,
  createConfigClient,
  createModelClient,
  createOnboardingClient,
  createProviderCatalogClient,
  createProviderClient,
  createSessionClient,
  createToolClient,
  resolveCatalogModels
} from '../api'
import { pushToast, tr } from '../ui'
import { selectedAgent } from './projectStore'
import { activeSessionId, onActiveSessionChange, sessions } from './sessionStore'

const ONBOARDING_DISMISSED_KEY = 'deepchat.nsh.onboardingDismissed'

export interface ModelSummary {
  id: string
  name: string
  providerId: string
  type?: ModelType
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

export type PermissionModeOption = 'default' | 'auto_approve' | 'full_access'

export function normalizePermissionMode(mode?: string | null): PermissionModeOption {
  if (mode === 'default' || mode === 'auto_approve') return mode
  return 'full_access'
}

export function isAcpProvider(provider: { id?: string | null; apiType?: string | null }): boolean {
  return provider.id === 'acp' || provider.apiType === 'acp'
}

export const providerSummaries = signal<ProviderSummaryItem[]>([])
export const catalogLoading = signal<boolean>(false)
export const catalogLoaded = signal<boolean>(false)

export type ThinkingEffortOption = 'off' | 'minimal' | 'low' | 'medium' | 'high' | 'xhigh' | 'max'

export interface ThinkingBudgetBounds {
  min?: number
  max?: number
  minOutputTokens?: number
  minOutputTokensForEffort?: number
  default?: number
  auto?: number
  off?: number
}

export interface ActiveModelCapabilityBounds {
  loading: boolean
  supportsReasoning: boolean
  reasoningMode?: ReasoningMode
  effortOptions: ThinkingEffortOption[]
  supportsThinkingBudget: boolean
  thinkingBudgetRange: ThinkingBudgetBounds
  defaultReasoningEnabled?: boolean
  defaultReasoningEffort?: ThinkingEffortOption
  configuredReasoningEffort?: ThinkingEffortOption
  configuredThinkingBudget?: number
  defaultToolMode?: ToolMode
  defaultTemperature?: number
  temperatureMode: 'editable' | 'fixed' | 'unsupported'
  fixedTemperature?: number
  maxTokensLimit: number
  contextLengthLimit: number
  speechRecognition: boolean
}

export interface AcpConfigOptionItem {
  id: string
  label: string
  description?: string | null
  type: 'select' | 'boolean'
  category?: string | null
  currentValue: string | boolean
  options?: Array<{
    value: string
    label: string
    description?: string | null
    groupId?: string | null
    groupLabel?: string | null
  }>
}

export interface AcpSlashCommandItem {
  name: string
  description: string
  input?: { hint: string } | null
}

export interface GenerationSettingsState {
  temperature: number
  maxTokens: number
  contextLength: number
  systemPrompt: string
  thinkingEffort: ThinkingEffortOption
  thinkingBudget: number | null
  hasExplicitReasoningEffort?: boolean
  hasExplicitThinkingBudget?: boolean
}

function parseThinkingEffort(raw?: string | null): ThinkingEffortOption | null {
  if (!raw) return null
  if (raw === 'none') return 'off'
  if (
    raw === 'minimal' ||
    raw === 'low' ||
    raw === 'medium' ||
    raw === 'high' ||
    raw === 'xhigh' ||
    raw === 'max'
  ) {
    return raw
  }
  return null
}

export function resolveDefaultThinkingEffort(
  caps: ActiveModelCapabilityBounds
): ThinkingEffortOption {
  if (!caps.supportsReasoning || caps.effortOptions.length === 0) return 'off'
  if (
    caps.configuredReasoningEffort &&
    caps.effortOptions.includes(caps.configuredReasoningEffort)
  ) {
    return caps.configuredReasoningEffort
  }
  if (caps.defaultReasoningEnabled === false) return 'off'
  if (
    caps.defaultReasoningEffort &&
    caps.defaultReasoningEffort !== 'off' &&
    caps.effortOptions.includes(caps.defaultReasoningEffort)
  ) {
    return caps.defaultReasoningEffort
  }
  if (caps.defaultReasoningEnabled === true || !caps.effortOptions.includes('off')) {
    return caps.effortOptions.includes('medium')
      ? 'medium'
      : (caps.effortOptions.find((opt) => opt !== 'off') ?? 'off')
  }
  return 'off'
}

export function resolveDefaultThinkingBudget(caps: ActiveModelCapabilityBounds): number | null {
  if (!caps.supportsReasoning || !caps.supportsThinkingBudget) return null
  const configured = caps.configuredThinkingBudget
  if (
    configured !== undefined &&
    (configured > 0 ||
      (configured === -1 && caps.thinkingBudgetRange.auto === -1) ||
      (configured === 0 && canDisableThinkingBudget(caps)))
  )
    return configured
  if (caps.defaultReasoningEnabled === false) return 0
  if (caps.defaultReasoningEnabled === true) {
    const range = caps.thinkingBudgetRange
    if (typeof range.default === 'number') return range.default
    if (typeof range.auto === 'number') return range.auto
    const min = typeof range.min === 'number' && range.min > 0 ? range.min : 1024
    const max =
      typeof range.max === 'number' && range.max >= min
        ? range.max
        : Math.max(min, Math.min(32768, caps.maxTokensLimit))
    return Math.min(max, Math.max(min, 4096))
  }
  return 0
}

export function canDisableThinkingBudget(caps: ActiveModelCapabilityBounds): boolean {
  if (!caps.supportsThinkingBudget) return true
  const range = caps.thinkingBudgetRange
  if (range.off === 0) return true
  if (caps.defaultReasoningEnabled === true && typeof range.min === 'number' && range.min > 0) {
    return false
  }
  return true
}

function resolveExplicitReasoningEnabledForQuery(): boolean | undefined {
  const ownerId = activeGenerationOwnerId ?? activeSessionId()
  if (ownerId) {
    const activeGen = sessionGenerationById()[ownerId]
    if (!activeGen) return undefined
    if (activeGen.hasExplicitReasoningEffort) {
      return activeGen.thinkingEffort !== 'off'
    }
    if (activeGen.hasExplicitThinkingBudget) {
      const b = activeGen.thinkingBudget
      return b === -1 || (typeof b === 'number' && b > 0)
    }
    return undefined
  }
  const draft = draftGenerationOverrides()
  const parsedEffort = parseThinkingEffort(draft.reasoningEffort)
  if (parsedEffort !== null) {
    return parsedEffort !== 'off'
  }
  if (typeof draft.thinkingBudget === 'number' && Number.isFinite(draft.thinkingBudget)) {
    return draft.thinkingBudget === -1 || draft.thinkingBudget > 0
  }
  return undefined
}

const DEFAULT_CAPABILITY_BOUNDS: ActiveModelCapabilityBounds = {
  loading: false,
  supportsReasoning: false,
  effortOptions: [],
  supportsThinkingBudget: false,
  thinkingBudgetRange: {},
  defaultTemperature: 0.6,
  temperatureMode: 'editable',
  maxTokensLimit: 32768,
  contextLengthLimit: 128000,
  speechRecognition: false
}

export function normalizeDisabledAgentToolNames(
  toolNames: readonly string[] | null | undefined
): string[] {
  if (!Array.isArray(toolNames)) {
    return []
  }

  return dimDisabledTools(
    Array.from(
      new Set(
        toolNames
          .filter((item): item is string => typeof item === 'string')
          .map((item) => item.trim())
          .filter(Boolean)
      )
    ).sort((left, right) => left.localeCompare(right))
  )
}

const DEFAULT_NORMALIZED_DISABLED_AGENT_TOOLS = normalizeDisabledAgentToolNames([
  ...DEFAULT_DISABLED_AGENT_TOOLS
])
let defaultAgentDisabledTools: string[] = [...DEFAULT_NORMALIZED_DISABLED_AGENT_TOOLS]

export const selectedProviderId = signal<string>('')
export const selectedModelId = signal<string>('')
export const thinkingEffort = signal<ThinkingEffortOption>('off')
export const thinkingBudgetSetting = signal<number | null>(null)
export const permissionMode = signal<PermissionModeOption>('full_access')
export const sessionPermissionModeById = signal<Record<string, PermissionModeOption>>({})
export const draftToolModeOverride = signal<ToolModeOverride>(null)
export const sessionToolModeOverrideById = signal<Record<string, ToolModeOverride>>({})
export const activeSessionToolModeOverride = signal<ToolModeOverride>(null)
export const toolModeSaving = signal<boolean>(false)
export const toolModeError = signal<string | null>(null)
export const draftDisabledAgentTools = signal<string[]>([
  ...DEFAULT_NORMALIZED_DISABLED_AGENT_TOOLS
])
export const sessionDisabledAgentToolsById = signal<Record<string, string[]>>({})
export const pendingDisabledAgentToolsById = signal<Record<string, string[]>>({})
export const temperatureSetting = signal<number>(0.6)
export const maxTokensSetting = signal<number>(32768)
export const contextLengthSetting = signal<number>(128000)
export const systemPromptSetting = signal<string>('')
export const draftGenerationOverrides = signal<Partial<SessionGenerationSettings>>({})
export const sessionGenerationById = signal<Record<string, GenerationSettingsState>>({})
export const activeModelCapabilities =
  signal<ActiveModelCapabilityBounds>(DEFAULT_CAPABILITY_BOUNDS)

export const activeModelDefaultToolMode = computed<ToolMode>(
  () => resolveToolMode(null, activeModelCapabilities().defaultToolMode).mode
)
export const activeToolModeOverride = computed<ToolModeOverride>(() => {
  const sid = activeSessionId()
  if (!sid) return draftToolModeOverride()
  const map = sessionToolModeOverrideById()
  return Object.prototype.hasOwnProperty.call(map, sid) ? map[sid] : null
})
export const resolvedActiveToolMode = computed<ToolMode>(
  () => resolveToolMode(activeToolModeOverride(), activeModelDefaultToolMode()).mode
)
export const activeDisabledAgentTools = computed<string[]>(() => {
  const sid = activeSessionId()
  if (!sid) return draftDisabledAgentTools()
  const map = sessionDisabledAgentToolsById()
  return Object.prototype.hasOwnProperty.call(map, sid) ? map[sid] : defaultAgentDisabledTools
})
export const activePendingDisabledAgentTools = computed<string[]>(() => {
  const sid = activeSessionId()
  return sid ? (pendingDisabledAgentToolsById()[sid] ?? []) : []
})

export type AcpConfigStatus = 'idle' | 'loading' | 'ready' | 'unsupported' | 'error'

export interface AcpComposerAuthChallenge {
  id?: string
  agentId: string
  agentName?: string
  workdir?: string
  methods?: AcpAuthMethodView[]
  origin?: AcpAuthChallenge['origin']
  sessionId?: string
  status?: 'ready' | 'auth_required' | 'unsupported'
  message?: string | null
  authUrl?: string | null
}

export const acpDraftSessionId = signal<string | null>(null)
export const acpConfigLoading = signal<boolean>(false)
export const acpConfigStatus = signal<AcpConfigStatus>('idle')
export const acpConfigError = signal<string | null>(null)
export const acpAuthChallenge = signal<AcpComposerAuthChallenge | null>(null)
export const acpConfigOptions = signal<AcpConfigOptionItem[]>([])
export const acpSessionCommands = signal<AcpSlashCommandItem[]>([])
export const acpConfigOptionsBySession = signal<Record<string, AcpConfigOptionItem[]>>({})
export const acpConfigStatusBySession = signal<Record<string, AcpConfigStatus>>({})
export const acpSessionCommandsBySession = signal<Record<string, AcpSlashCommandItem[]>>({})

export const onboardingRequired = signal<boolean>(false)
export const onboardingDismissed = signal<boolean>(false)

let capabilityReqSeq = 0
let acpWarmupSeq = 0
let acpWarmupAgentId: string | null = null
let acpWarmupProjectDir = ''
let acpActiveSessionOwnerId: string | null = null
let acpDraftOwner: {
  sessionId: string
  agentId: string
  projectDir: string
  permissionMode: PermissionModeOption
} | null = null
const acpConfigVersionBySession = new Map<string, number>()
const acpConfigEventSeqBySession = new Map<string, number>()
const acpCommandsVersionBySession = new Map<string, number>()
const acpCommandsEventSeqBySession = new Map<string, number>()
const acpOptionWriteSeqBySession = new Map<string, number>()
let generationHydrateSeq = 0
let activeGenerationOwnerId: string | null = null
let defaultAgentSystemPrompt = ''
const pendingModelUpdates = new Map<string, Promise<void>>()
const modelWriteSeqBySession = new Map<string, number>()
const confirmedModelBySession = new Map<string, { providerId: string; modelId: string }>()
const pendingGenerationUpdates = new Map<string, Promise<void>>()
const generationWriteSeqBySession = new Map<string, number>()
const confirmedGenerationBySession = new Map<string, GenerationSettingsState>()
const debouncedGenerationPatchesBySession = new Map<string, Partial<SessionGenerationSettings>>()
const debouncedGenerationTimersBySession = new Map<string, ReturnType<typeof setTimeout>>()
const debouncedGenerationRefreshBySession = new Map<string, boolean>()
let permissionModeHydrateSeq = 0
let activePermissionOwnerId: string | null = null
let defaultAgentPermissionMode: PermissionModeOption = 'full_access'
let draftPermissionModeOverride: PermissionModeOption | null = null
const pendingPermissionModeUpdates = new Map<string, Promise<void>>()
const permissionModeVersionBySession = new Map<string, number>()
const permissionModeWriteSeqBySession = new Map<string, number>()
const confirmedPermissionModeBySession = new Map<string, PermissionModeOption>()

let toolModeHydrateSeq = 0
let activeToolModeOwnerId: string | null = null
let defaultAgentToolModeOverride: ToolModeOverride = null
let draftToolModeTouched = false
const pendingToolModeUpdates = new Map<string, Promise<void>>()
const toolModeVersionBySession = new Map<string, number>()
const toolModeWriteSeqBySession = new Map<string, number>()
const confirmedToolModeBySession = new Map<string, ToolModeOverride>()

let draftDisabledAgentToolsTouched = false
const pendingDisabledToolsUpdates = new Map<string, Promise<void>>()
const disabledToolsVersionBySession = new Map<string, number>()
const disabledToolsWriteSeqBySession = new Map<string, number>()
const confirmedDisabledToolsBySession = new Map<string, string[]>()
const pendingDisabledToolCountsBySession = new Map<string, Map<string, number>>()

function bumpSessionToolModeVersion(sessionId: string): number {
  const next = (toolModeVersionBySession.get(sessionId) ?? 0) + 1
  toolModeVersionBySession.set(sessionId, next)
  return next
}

function bumpSessionToolModeWriteSeq(sessionId: string): number {
  const next = (toolModeWriteSeqBySession.get(sessionId) ?? 0) + 1
  toolModeWriteSeqBySession.set(sessionId, next)
  return next
}

export function getSessionToolModeWriteSeq(sessionId: string): number {
  return toolModeWriteSeqBySession.get(sessionId) ?? 0
}

export function resetDraftToolModeOverride(): void {
  draftToolModeTouched = false
  draftToolModeOverride.set(defaultAgentToolModeOverride)
  if (activeSessionId() === null) {
    activeToolModeOwnerId = null
    activeSessionToolModeOverride.set(defaultAgentToolModeOverride)
    toolModeError.set(null)
  }
}

export function activateNewThreadToolMode(): void {
  toolModeHydrateSeq += 1
  activeToolModeOwnerId = null
  toolModeError.set(null)
  activeSessionToolModeOverride.set(draftToolModeOverride())
}

export function recordSessionToolModeOverride(sessionId: string, override: ToolModeOverride): void {
  const normalized = normalizeToolModeOverride(override)
  toolModeHydrateSeq += 1
  bumpSessionToolModeVersion(sessionId)
  bumpSessionToolModeWriteSeq(sessionId)
  confirmedToolModeBySession.set(sessionId, normalized)
  sessionToolModeOverrideById.update((map) => ({ ...map, [sessionId]: normalized }))
  activeToolModeOwnerId = sessionId
  activeSessionToolModeOverride.set(normalized)
  toolModeError.set(null)
}

export async function hydrateSessionToolMode(
  sessionId: string,
  options?: { knownOverride?: ToolModeOverride; writeSeqAtStart?: number }
): Promise<void> {
  const globalSeq = ++toolModeHydrateSeq
  const sessionVersion = bumpSessionToolModeVersion(sessionId)
  const writeSeqAtStart = options?.writeSeqAtStart ?? toolModeWriteSeqBySession.get(sessionId) ?? 0
  activeToolModeOwnerId = sessionId
  toolModeError.set(null)
  const cachedMap = sessionToolModeOverrideById()
  activeSessionToolModeOverride.set(
    Object.prototype.hasOwnProperty.call(cachedMap, sessionId) ? cachedMap[sessionId] : null
  )

  if (options?.knownOverride !== undefined) {
    if (
      (toolModeWriteSeqBySession.get(sessionId) ?? 0) !== writeSeqAtStart ||
      pendingToolModeUpdates.has(sessionId)
    ) {
      return
    }
    const normalized = normalizeToolModeOverride(options.knownOverride)
    confirmedToolModeBySession.set(sessionId, normalized)
    sessionToolModeOverrideById.update((map) => ({ ...map, [sessionId]: normalized }))
    if (globalSeq === toolModeHydrateSeq && activeToolModeOwnerId === sessionId) {
      activeSessionToolModeOverride.set(normalized)
    }
    return
  }

  if (coreStatus().state !== 'ready') return
  try {
    const pendingWrite = pendingToolModeUpdates.get(sessionId)
    if (pendingWrite) {
      await pendingWrite.catch(() => {})
      if (
        toolModeVersionBySession.get(sessionId) !== sessionVersion ||
        (toolModeWriteSeqBySession.get(sessionId) ?? 0) !== writeSeqAtStart
      ) {
        return
      }
    }
    const client = createSessionClient()
    let rawOverride: ToolModeOverride | undefined
    if (typeof client.getLightweightByIds === 'function') {
      const items = await client.getLightweightByIds([sessionId]).catch(() => [])
      const match = Array.isArray(items) ? items.find((item) => item.id === sessionId) : undefined
      if (match && 'toolModeOverride' in match) {
        rawOverride = normalizeToolModeOverride(match.toolModeOverride)
      }
    }
    if (rawOverride === undefined && typeof client.getActive === 'function') {
      const activeRes = await client.getActive().catch(() => null)
      if (activeRes?.session?.id === sessionId && 'toolModeOverride' in activeRes.session) {
        rawOverride = normalizeToolModeOverride(activeRes.session.toolModeOverride)
      }
    }
    if (
      rawOverride === undefined ||
      toolModeVersionBySession.get(sessionId) !== sessionVersion ||
      (toolModeWriteSeqBySession.get(sessionId) ?? 0) !== writeSeqAtStart
    ) {
      return
    }
    confirmedToolModeBySession.set(sessionId, rawOverride)
    sessionToolModeOverrideById.update((map) => ({ ...map, [sessionId]: rawOverride! }))
    if (globalSeq === toolModeHydrateSeq && activeToolModeOwnerId === sessionId) {
      activeSessionToolModeOverride.set(rawOverride)
    }
  } catch {
    // keep cached/current override if session does not expose toolModeOverride
  }
}

export async function setActiveToolMode(
  mode: ToolModeOverride,
  sessionId: string | null
): Promise<boolean> {
  const normalized = normalizeToolModeOverride(mode)
  toolModeHydrateSeq += 1
  toolModeError.set(null)

  if (!sessionId) {
    draftToolModeTouched = true
    activeToolModeOwnerId = null
    draftToolModeOverride.set(normalized)
    activeSessionToolModeOverride.set(normalized)
    return true
  }

  const cachedMap = sessionToolModeOverrideById()
  if (
    !confirmedToolModeBySession.has(sessionId) ||
    !Object.prototype.hasOwnProperty.call(cachedMap, sessionId)
  ) {
    const baseline = Object.prototype.hasOwnProperty.call(cachedMap, sessionId)
      ? cachedMap[sessionId]
      : null
    confirmedToolModeBySession.set(sessionId, baseline)
  }

  bumpSessionToolModeVersion(sessionId)
  const writeSeq = bumpSessionToolModeWriteSeq(sessionId)
  activeToolModeOwnerId = sessionId
  sessionToolModeOverrideById.update((map) => ({ ...map, [sessionId]: normalized }))
  activeSessionToolModeOverride.set(normalized)

  if (coreStatus().state !== 'ready') {
    confirmedToolModeBySession.set(sessionId, normalized)
    return true
  }

  const previousChain = pendingToolModeUpdates.get(sessionId) ?? Promise.resolve()
  let succeeded = true
  toolModeSaving.set(true)
  const task = previousChain
    .catch(() => {})
    .then(async () => {
      try {
        const updatedSession = await createSessionClient().setSessionToolMode(sessionId, normalized)
        const confirmed =
          updatedSession && 'toolModeOverride' in updatedSession
            ? normalizeToolModeOverride(updatedSession.toolModeOverride)
            : normalized
        confirmedToolModeBySession.set(sessionId, confirmed)
        if (toolModeWriteSeqBySession.get(sessionId) === writeSeq) {
          sessionToolModeOverrideById.update((map) => ({ ...map, [sessionId]: confirmed }))
          if (activeToolModeOwnerId === sessionId) {
            activeSessionToolModeOverride.set(confirmed)
          }
        }
      } catch (error) {
        succeeded = false
        if (toolModeWriteSeqBySession.get(sessionId) === writeSeq) {
          const rollbackMode = confirmedToolModeBySession.get(sessionId) ?? null
          sessionToolModeOverrideById.update((map) => ({ ...map, [sessionId]: rollbackMode }))
          if (activeToolModeOwnerId === sessionId) {
            activeSessionToolModeOverride.set(rollbackMode)
            toolModeError.set(tr('chat.input.toolMode.updateFailed'))
          }
        }
        pushToast({
          title: tr('chat.input.toolMode.updateFailed'),
          description: error instanceof Error ? error.message : String(error),
          tone: 'error',
          durationMs: 3200
        })
      } finally {
        if (toolModeWriteSeqBySession.get(sessionId) === writeSeq) {
          toolModeSaving.set(false)
        }
      }
    })
  pendingToolModeUpdates.set(sessionId, task)
  void task.finally(() => {
    if (pendingToolModeUpdates.get(sessionId) === task) {
      pendingToolModeUpdates.delete(sessionId)
    }
  })
  await task
  return succeeded
}

export async function waitPendingToolModeUpdate(sessionId: string): Promise<void> {
  const pending = pendingToolModeUpdates.get(sessionId)
  if (!pending) return
  try {
    await pending
  } catch {
    // error already handled in setActiveToolMode
  }
}

function bumpSessionDisabledToolsVersion(sessionId: string): number {
  const next = (disabledToolsVersionBySession.get(sessionId) ?? 0) + 1
  disabledToolsVersionBySession.set(sessionId, next)
  return next
}

function bumpSessionDisabledToolsWriteSeq(sessionId: string): number {
  const next = (disabledToolsWriteSeqBySession.get(sessionId) ?? 0) + 1
  disabledToolsWriteSeqBySession.set(sessionId, next)
  return next
}

function adjustSessionPendingDisabledTools(
  sessionId: string,
  toolNames: readonly string[],
  delta: 1 | -1
): void {
  const normalized = normalizeDisabledAgentToolNames(toolNames)
  if (normalized.length === 0) return
  let counts = pendingDisabledToolCountsBySession.get(sessionId)
  if (!counts) {
    if (delta < 0) return
    counts = new Map<string, number>()
    pendingDisabledToolCountsBySession.set(sessionId, counts)
  }
  for (const name of normalized) {
    const nextCount = (counts.get(name) ?? 0) + delta
    if (nextCount > 0) {
      counts.set(name, nextCount)
    } else {
      counts.delete(name)
    }
  }
  const activeNames = Array.from(counts.keys()).sort((left, right) => left.localeCompare(right))
  if (activeNames.length === 0) {
    pendingDisabledToolCountsBySession.delete(sessionId)
    pendingDisabledAgentToolsById.update((map) => {
      if (!Object.prototype.hasOwnProperty.call(map, sessionId)) return map
      const next = { ...map }
      delete next[sessionId]
      return next
    })
  } else {
    pendingDisabledAgentToolsById.update((map) => ({ ...map, [sessionId]: activeNames }))
  }
}

export function resetDraftDisabledAgentTools(): void {
  draftDisabledAgentToolsTouched = false
  draftDisabledAgentTools.set([...defaultAgentDisabledTools])
}

export function recordSessionDisabledAgentTools(
  sessionId: string,
  disabledTools: readonly string[]
): void {
  const normalized = normalizeDisabledAgentToolNames(disabledTools)
  bumpSessionDisabledToolsVersion(sessionId)
  bumpSessionDisabledToolsWriteSeq(sessionId)
  confirmedDisabledToolsBySession.set(sessionId, normalized)
  sessionDisabledAgentToolsById.update((map) => ({ ...map, [sessionId]: normalized }))
}

export async function hydrateSessionDisabledAgentTools(sessionId: string): Promise<string[]> {
  const sessionVersion = bumpSessionDisabledToolsVersion(sessionId)
  const writeSeqAtStart = disabledToolsWriteSeqBySession.get(sessionId) ?? 0
  const cachedMap = sessionDisabledAgentToolsById()
  const fallback = Object.prototype.hasOwnProperty.call(cachedMap, sessionId)
    ? cachedMap[sessionId]
    : [...defaultAgentDisabledTools]
  if (coreStatus().state !== 'ready') return fallback
  try {
    const pendingWrite = pendingDisabledToolsUpdates.get(sessionId)
    if (pendingWrite) {
      await pendingWrite.catch(() => {})
      if (
        disabledToolsVersionBySession.get(sessionId) !== sessionVersion ||
        (disabledToolsWriteSeqBySession.get(sessionId) ?? 0) !== writeSeqAtStart
      ) {
        return sessionDisabledAgentToolsById()[sessionId] ?? fallback
      }
    }
    const client = createSessionClient()
    if (typeof client.getSessionDisabledAgentTools !== 'function') {
      return fallback
    }
    const raw = await client.getSessionDisabledAgentTools(sessionId)
    if (
      disabledToolsVersionBySession.get(sessionId) !== sessionVersion ||
      (disabledToolsWriteSeqBySession.get(sessionId) ?? 0) !== writeSeqAtStart
    ) {
      return sessionDisabledAgentToolsById()[sessionId] ?? fallback
    }
    const normalized = normalizeDisabledAgentToolNames(raw)
    confirmedDisabledToolsBySession.set(sessionId, normalized)
    sessionDisabledAgentToolsById.update((map) => ({ ...map, [sessionId]: normalized }))
    return normalized
  } catch {
    return sessionDisabledAgentToolsById()[sessionId] ?? fallback
  }
}

export async function setActiveDisabledAgentTools(
  disabledTools: readonly string[],
  sessionId: string | null,
  affectedToolNames?: readonly string[]
): Promise<boolean> {
  const nextList = normalizeDisabledAgentToolNames(disabledTools)

  if (!sessionId) {
    draftDisabledAgentToolsTouched = true
    draftDisabledAgentTools.set(nextList)
    return true
  }

  const cachedMap = sessionDisabledAgentToolsById()
  const currentList = Object.prototype.hasOwnProperty.call(cachedMap, sessionId)
    ? cachedMap[sessionId]
    : [...defaultAgentDisabledTools]
  if (
    !confirmedDisabledToolsBySession.has(sessionId) ||
    !Object.prototype.hasOwnProperty.call(cachedMap, sessionId)
  ) {
    confirmedDisabledToolsBySession.set(sessionId, [...currentList])
  }

  const affected =
    affectedToolNames && affectedToolNames.length > 0
      ? [...affectedToolNames]
      : Array.from(
          new Set([
            ...currentList.filter((name) => !nextList.includes(name)),
            ...nextList.filter((name) => !currentList.includes(name))
          ])
        )

  bumpSessionDisabledToolsVersion(sessionId)
  const writeSeq = bumpSessionDisabledToolsWriteSeq(sessionId)
  sessionDisabledAgentToolsById.update((map) => ({ ...map, [sessionId]: nextList }))

  if (coreStatus().state !== 'ready') {
    confirmedDisabledToolsBySession.set(sessionId, nextList)
    return true
  }

  adjustSessionPendingDisabledTools(sessionId, affected, 1)
  const previousChain = pendingDisabledToolsUpdates.get(sessionId) ?? Promise.resolve()
  let succeeded = true
  const task = previousChain
    .catch(() => {})
    .then(async () => {
      try {
        const persisted = await createSessionClient().updateSessionDisabledAgentTools(
          sessionId,
          nextList
        )
        const confirmed = normalizeDisabledAgentToolNames(
          Array.isArray(persisted) ? persisted : nextList
        )
        confirmedDisabledToolsBySession.set(sessionId, confirmed)
        if (disabledToolsWriteSeqBySession.get(sessionId) === writeSeq) {
          sessionDisabledAgentToolsById.update((map) => ({ ...map, [sessionId]: confirmed }))
        }
      } catch (error) {
        succeeded = false
        if (disabledToolsWriteSeqBySession.get(sessionId) === writeSeq) {
          const rollbackList = confirmedDisabledToolsBySession.get(sessionId) ?? [
            ...defaultAgentDisabledTools
          ]
          sessionDisabledAgentToolsById.update((map) => ({
            ...map,
            [sessionId]: [...rollbackList]
          }))
        }
        pushToast({
          title: tr('common.error.operationFailed'),
          description: error instanceof Error ? error.message : String(error),
          tone: 'error',
          durationMs: 3200
        })
      } finally {
        adjustSessionPendingDisabledTools(sessionId, affected, -1)
      }
    })
  pendingDisabledToolsUpdates.set(sessionId, task)
  void task.finally(() => {
    if (pendingDisabledToolsUpdates.get(sessionId) === task) {
      pendingDisabledToolsUpdates.delete(sessionId)
    }
  })
  await task
  return succeeded
}

export async function toggleActiveAgentTool(
  toolName: string,
  sessionId: string | null
): Promise<boolean> {
  const normalizedTarget = normalizeDisabledAgentToolNames([toolName])[0]
  if (!normalizedTarget) return false
  const current = sessionId
    ? (sessionDisabledAgentToolsById()[sessionId] ?? defaultAgentDisabledTools)
    : draftDisabledAgentTools()
  const nextSet = new Set(normalizeDisabledAgentToolNames(current))
  if (nextSet.has(normalizedTarget)) {
    nextSet.delete(normalizedTarget)
  } else {
    nextSet.add(normalizedTarget)
  }
  return await setActiveDisabledAgentTools(Array.from(nextSet), sessionId, [normalizedTarget])
}

export async function setActiveAgentToolGroupEnabled(
  toolNames: readonly string[],
  enabled: boolean,
  sessionId: string | null
): Promise<boolean> {
  const groupTools = normalizeDisabledAgentToolNames(toolNames)
  if (groupTools.length === 0) return true
  const current = sessionId
    ? (sessionDisabledAgentToolsById()[sessionId] ?? defaultAgentDisabledTools)
    : draftDisabledAgentTools()
  const normalizedCurrent = normalizeDisabledAgentToolNames(current)
  const nextSet = new Set(normalizedCurrent)
  for (const name of groupTools) {
    if (enabled) {
      nextSet.delete(name)
    } else {
      nextSet.add(name)
    }
  }
  const nextList = normalizeDisabledAgentToolNames(Array.from(nextSet))
  if (nextList.join('\n') === normalizedCurrent.join('\n')) {
    return true
  }
  return await setActiveDisabledAgentTools(nextList, sessionId, groupTools)
}

export async function waitPendingDisabledAgentToolsUpdate(sessionId: string): Promise<void> {
  const pending = pendingDisabledToolsUpdates.get(sessionId)
  if (!pending) return
  try {
    await pending
  } catch {
    // error already handled in setActiveDisabledAgentTools
  }
}

export async function waitPendingSessionConfigUpdates(sessionId: string): Promise<void> {
  flushDebouncedGenerationUpdate(sessionId)
  for (let round = 0; round < 3; round += 1) {
    const pending: Array<Promise<void>> = []
    const modelUpd = pendingModelUpdates.get(sessionId)
    if (modelUpd) pending.push(modelUpd)
    const genUpd = pendingGenerationUpdates.get(sessionId)
    if (genUpd) pending.push(genUpd)
    const perm = pendingPermissionModeUpdates.get(sessionId)
    if (perm) pending.push(perm)
    const toolMode = pendingToolModeUpdates.get(sessionId)
    if (toolMode) pending.push(toolMode)
    const disabledTools = pendingDisabledToolsUpdates.get(sessionId)
    if (disabledTools) pending.push(disabledTools)
    if (pending.length === 0) return
    try {
      await Promise.all(pending)
    } catch {
      // errors already handled in individual setters
    }
    flushDebouncedGenerationUpdate(sessionId)
  }
}

function bumpSessionPermissionVersion(sessionId: string): number {
  const next = (permissionModeVersionBySession.get(sessionId) ?? 0) + 1
  permissionModeVersionBySession.set(sessionId, next)
  return next
}

function bumpSessionPermissionWriteSeq(sessionId: string): number {
  const next = (permissionModeWriteSeqBySession.get(sessionId) ?? 0) + 1
  permissionModeWriteSeqBySession.set(sessionId, next)
  return next
}

export function resetDraftPermissionModeOverride(): void {
  draftPermissionModeOverride = null
}

export function activateNewThreadPermissionMode(): void {
  permissionModeHydrateSeq += 1
  activePermissionOwnerId = null
  permissionMode.set(draftPermissionModeOverride ?? defaultAgentPermissionMode)
}

export function recordSessionPermissionMode(sessionId: string, mode: PermissionModeOption): void {
  const normalized = normalizePermissionMode(mode)
  permissionModeHydrateSeq += 1
  bumpSessionPermissionVersion(sessionId)
  bumpSessionPermissionWriteSeq(sessionId)
  confirmedPermissionModeBySession.set(sessionId, normalized)
  sessionPermissionModeById.update((map) => ({ ...map, [sessionId]: normalized }))
  activePermissionOwnerId = sessionId
  permissionMode.set(normalized)
}

export async function hydrateSessionPermissionMode(sessionId: string): Promise<void> {
  const globalSeq = ++permissionModeHydrateSeq
  const sessionVersion = bumpSessionPermissionVersion(sessionId)
  const writeSeqAtStart = permissionModeWriteSeqBySession.get(sessionId) ?? 0
  activePermissionOwnerId = sessionId
  const cached = sessionPermissionModeById()[sessionId]
  if (cached) {
    permissionMode.set(cached)
  }
  if (coreStatus().state !== 'ready') return
  try {
    const pendingWrite = pendingPermissionModeUpdates.get(sessionId)
    if (pendingWrite) {
      await pendingWrite.catch(() => {})
      if (
        permissionModeVersionBySession.get(sessionId) !== sessionVersion ||
        (permissionModeWriteSeqBySession.get(sessionId) ?? 0) !== writeSeqAtStart
      ) {
        return
      }
    }
    const raw = await createSessionClient().getPermissionMode(sessionId)
    const normalized = normalizePermissionMode(raw)
    if (
      permissionModeVersionBySession.get(sessionId) !== sessionVersion ||
      (permissionModeWriteSeqBySession.get(sessionId) ?? 0) !== writeSeqAtStart
    ) {
      return
    }
    confirmedPermissionModeBySession.set(sessionId, normalized)
    sessionPermissionModeById.update((map) => ({ ...map, [sessionId]: normalized }))
    if (globalSeq === permissionModeHydrateSeq && activePermissionOwnerId === sessionId) {
      permissionMode.set(normalized)
    }
  } catch {
    // keep cached/current mode if session does not expose permissionMode
  }
}

export async function setActivePermissionMode(
  mode: PermissionModeOption,
  sessionId: string | null
): Promise<boolean> {
  const normalized = normalizePermissionMode(mode)
  permissionModeHydrateSeq += 1

  if (!sessionId) {
    activePermissionOwnerId = null
    draftPermissionModeOverride = normalized
    permissionMode.set(normalized)
    return true
  }

  const cachedMap = sessionPermissionModeById()
  if (!confirmedPermissionModeBySession.has(sessionId) || !(sessionId in cachedMap)) {
    const baseline = cachedMap[sessionId] ?? permissionMode()
    confirmedPermissionModeBySession.set(sessionId, baseline)
  }

  bumpSessionPermissionVersion(sessionId)
  const writeSeq = bumpSessionPermissionWriteSeq(sessionId)
  activePermissionOwnerId = sessionId
  permissionMode.set(normalized)
  sessionPermissionModeById.update((map) => ({ ...map, [sessionId]: normalized }))

  if (coreStatus().state !== 'ready') {
    confirmedPermissionModeBySession.set(sessionId, normalized)
    return true
  }

  const previousChain = pendingPermissionModeUpdates.get(sessionId) ?? Promise.resolve()
  let succeeded = true
  const task = previousChain
    .catch(() => {})
    .then(async () => {
      try {
        await createSessionClient().setPermissionMode(sessionId, normalized)
        confirmedPermissionModeBySession.set(sessionId, normalized)
        if (permissionModeWriteSeqBySession.get(sessionId) === writeSeq) {
          sessionPermissionModeById.update((map) => ({ ...map, [sessionId]: normalized }))
          if (activePermissionOwnerId === sessionId) {
            permissionMode.set(normalized)
          }
        }
      } catch (error) {
        succeeded = false
        if (permissionModeWriteSeqBySession.get(sessionId) === writeSeq) {
          const rollbackMode =
            confirmedPermissionModeBySession.get(sessionId) ?? defaultAgentPermissionMode
          sessionPermissionModeById.update((map) => ({ ...map, [sessionId]: rollbackMode }))
          if (activePermissionOwnerId === sessionId) {
            permissionMode.set(rollbackMode)
          }
        }
        pushToast({
          title: tr('common.error.operationFailed'),
          description: error instanceof Error ? error.message : String(error),
          tone: 'error',
          durationMs: 3200
        })
      }
    })
  pendingPermissionModeUpdates.set(sessionId, task)
  void task.finally(() => {
    if (pendingPermissionModeUpdates.get(sessionId) === task) {
      pendingPermissionModeUpdates.delete(sessionId)
    }
  })
  await task
  return succeeded
}

export async function waitPendingPermissionModeUpdate(sessionId: string): Promise<void> {
  const pending = pendingPermissionModeUpdates.get(sessionId)
  if (!pending) return
  try {
    await pending
  } catch {
    // error already handled & toasted in setActivePermissionMode
  }
}

function bumpSessionModelWriteSeq(sessionId: string): number {
  const next = (modelWriteSeqBySession.get(sessionId) ?? 0) + 1
  modelWriteSeqBySession.set(sessionId, next)
  return next
}

function bumpSessionGenerationWriteSeq(sessionId: string): number {
  const next = (generationWriteSeqBySession.get(sessionId) ?? 0) + 1
  generationWriteSeqBySession.set(sessionId, next)
  return next
}

export function resetDraftGenerationOverrides(): void {
  draftGenerationOverrides.set({})
}

export function setDraftGenerationField<K extends keyof SessionGenerationSettings>(
  key: K,
  value: SessionGenerationSettings[K]
): void {
  draftGenerationOverrides.update((prev) => ({ ...prev, [key]: value }))
}

export function getFirstTurnGenerationSettings(): Partial<SessionGenerationSettings> | undefined {
  const overrides = draftGenerationOverrides()
  return Object.keys(overrides).length > 0 ? { ...overrides } : undefined
}

export function applyGenerationStateToSignals(state: Partial<GenerationSettingsState>): void {
  if (typeof state.temperature === 'number' && Number.isFinite(state.temperature)) {
    temperatureSetting.set(Math.round(state.temperature * 100) / 100)
  }
  if (typeof state.maxTokens === 'number' && Number.isFinite(state.maxTokens)) {
    maxTokensSetting.set(state.maxTokens)
  }
  if (typeof state.contextLength === 'number' && Number.isFinite(state.contextLength)) {
    contextLengthSetting.set(state.contextLength)
  }
  if (typeof state.systemPrompt === 'string') {
    systemPromptSetting.set(state.systemPrompt)
  }
  if (state.thinkingEffort) {
    thinkingEffort.set(state.thinkingEffort)
  }
  if (state.thinkingBudget !== undefined) {
    thinkingBudgetSetting.set(state.thinkingBudget)
  }
}

export async function syncDraftAgentDefaults(agentId: string): Promise<void> {
  if (!agentId || coreStatus().state !== 'ready') return
  try {
    const cfg = await createConfigClient().resolveDeepChatAgentConfig(agentId)
    if (selectedAgent().id !== agentId) return
    const sp = typeof cfg?.systemPrompt === 'string' ? cfg.systemPrompt : ''
    defaultAgentSystemPrompt = sp
    if (
      activeSessionId() === null &&
      activeGenerationOwnerId === null &&
      draftGenerationOverrides().systemPrompt === undefined
    ) {
      systemPromptSetting.set(sp)
    }
  } catch {
    // keep previous default agent prompt
  }
}

export function activateNewThreadGenerationSettings(): void {
  generationHydrateSeq += 1
  activeGenerationOwnerId = null
  activateNewThreadToolMode()
  const draft = draftGenerationOverrides()
  const caps = activeModelCapabilities()
  const effort: ThinkingEffortOption =
    parseThinkingEffort(draft.reasoningEffort) ?? resolveDefaultThinkingEffort(caps)
  const budget: number | null =
    typeof draft.thinkingBudget === 'number'
      ? draft.thinkingBudget
      : resolveDefaultThinkingBudget(caps)
  const fallbackTemp =
    caps.temperatureMode === 'fixed' && typeof caps.fixedTemperature === 'number'
      ? caps.fixedTemperature
      : (caps.defaultTemperature ?? 0.6)
  applyGenerationStateToSignals({
    temperature: typeof draft.temperature === 'number' ? draft.temperature : fallbackTemp,
    maxTokens: typeof draft.maxTokens === 'number' ? draft.maxTokens : caps.maxTokensLimit,
    contextLength:
      typeof draft.contextLength === 'number' ? draft.contextLength : caps.contextLengthLimit,
    systemPrompt:
      typeof draft.systemPrompt === 'string' ? draft.systemPrompt : defaultAgentSystemPrompt,
    thinkingEffort: effort,
    thinkingBudget: budget
  })
}

function mapRawGenerationSettings(
  raw: SessionGenerationSettings,
  caps: ActiveModelCapabilityBounds
): GenerationSettingsState {
  const parsedEffort = parseThinkingEffort(raw.reasoningEffort)
  const effort: ThinkingEffortOption = parsedEffort ?? resolveDefaultThinkingEffort(caps)
  const parsedBudget =
    typeof raw.thinkingBudget === 'number' && Number.isFinite(raw.thinkingBudget)
      ? raw.thinkingBudget
      : null
  const budget: number | null =
    parsedBudget !== null ? parsedBudget : resolveDefaultThinkingBudget(caps)
  return {
    temperature:
      typeof raw.temperature === 'number' && Number.isFinite(raw.temperature)
        ? raw.temperature
        : (caps.defaultTemperature ?? 0.6),
    maxTokens:
      typeof raw.maxTokens === 'number' && raw.maxTokens > 0 ? raw.maxTokens : caps.maxTokensLimit,
    contextLength:
      typeof raw.contextLength === 'number' && raw.contextLength > 0
        ? raw.contextLength
        : caps.contextLengthLimit,
    systemPrompt: typeof raw.systemPrompt === 'string' ? raw.systemPrompt : '',
    thinkingEffort: effort,
    thinkingBudget: budget,
    hasExplicitReasoningEffort: parsedEffort !== null,
    hasExplicitThinkingBudget: parsedBudget !== null
  }
}

export async function hydrateSessionGenerationSettings(
  sessionId: string,
  options?: { skipPendingModelWait?: boolean }
): Promise<void> {
  const seq = ++generationHydrateSeq
  const writeSeqAtStart = generationWriteSeqBySession.get(sessionId) ?? 0
  activeGenerationOwnerId = sessionId
  const cached = sessionGenerationById()[sessionId]
  if (cached) {
    applyGenerationStateToSignals(cached)
  }
  if (coreStatus().state !== 'ready') return
  try {
    if (!options?.skipPendingModelWait) {
      const pendingModel = pendingModelUpdates.get(sessionId)
      if (pendingModel) {
        await pendingModel.catch(() => {})
      }
    }
    const pendingGen = pendingGenerationUpdates.get(sessionId)
    if (pendingGen) {
      await pendingGen.catch(() => {})
    }
    if ((generationWriteSeqBySession.get(sessionId) ?? 0) !== writeSeqAtStart) {
      return
    }
    if (debouncedGenerationPatchesBySession.has(sessionId)) return
    const raw = await createSessionClient().getSessionGenerationSettings(sessionId)
    if (!raw) return
    if ((generationWriteSeqBySession.get(sessionId) ?? 0) !== writeSeqAtStart) {
      return
    }
    const mapped = mapRawGenerationSettings(raw, activeModelCapabilities())
    confirmedGenerationBySession.set(sessionId, mapped)
    sessionGenerationById.update((m) => ({ ...m, [sessionId]: mapped }))
    if (seq === generationHydrateSeq && activeGenerationOwnerId === sessionId) {
      applyGenerationStateToSignals(mapped)
    }
  } catch {
    // keep cached/current values if session doesn't expose generation settings (e.g. ACP)
  }
}

export function recordSessionGenerationUpdate(
  sessionId: string,
  patch: Partial<GenerationSettingsState>
): void {
  sessionGenerationById.update((map) => {
    const prev: GenerationSettingsState = map[sessionId] ?? {
      temperature: temperatureSetting(),
      maxTokens: maxTokensSetting(),
      contextLength: contextLengthSetting(),
      systemPrompt: systemPromptSetting(),
      thinkingEffort: thinkingEffort(),
      thinkingBudget: thinkingBudgetSetting()
    }
    return { ...map, [sessionId]: { ...prev, ...patch } }
  })
}

function enqueueSessionGenerationPatch(
  sessionId: string,
  patch: Partial<SessionGenerationSettings>,
  refreshCapabilities: boolean
): Promise<boolean> {
  if (coreStatus().state !== 'ready') {
    const current = sessionGenerationById()[sessionId]
    if (current) {
      confirmedGenerationBySession.set(sessionId, current)
    }
    if (refreshCapabilities) {
      void refreshActiveModelCapabilities()
    }
    return Promise.resolve(true)
  }

  const writeSeq = bumpSessionGenerationWriteSeq(sessionId)
  const previousChain = pendingGenerationUpdates.get(sessionId) ?? Promise.resolve()
  let succeeded = true
  const task = previousChain
    .catch(() => {})
    .then(async () => {
      try {
        const updated = await createSessionClient().updateSessionGenerationSettings(
          sessionId,
          patch
        )
        const mapped = updated
          ? mapRawGenerationSettings(updated, activeModelCapabilities())
          : (sessionGenerationById()[sessionId] ?? {
              temperature: temperatureSetting(),
              maxTokens: maxTokensSetting(),
              contextLength: contextLengthSetting(),
              systemPrompt: systemPromptSetting(),
              thinkingEffort: thinkingEffort(),
              thinkingBudget: thinkingBudgetSetting()
            })
        confirmedGenerationBySession.set(sessionId, mapped)
        if (generationWriteSeqBySession.get(sessionId) === writeSeq) {
          sessionGenerationById.update((map) => ({ ...map, [sessionId]: mapped }))
          if (activeGenerationOwnerId === sessionId) {
            applyGenerationStateToSignals(mapped)
          }
        }
        if (refreshCapabilities && activeGenerationOwnerId === sessionId) {
          await refreshActiveModelCapabilities()
        }
      } catch (error) {
        succeeded = false
        if (generationWriteSeqBySession.get(sessionId) === writeSeq) {
          const rollback = confirmedGenerationBySession.get(sessionId)
          if (rollback) {
            sessionGenerationById.update((map) => ({ ...map, [sessionId]: rollback }))
            if (activeGenerationOwnerId === sessionId) {
              applyGenerationStateToSignals(rollback)
            }
          }
        }
        pushToast({
          title: tr('common.error.operationFailed'),
          description: error instanceof Error ? error.message : String(error),
          tone: 'error',
          durationMs: 3200
        })
      }
    })
  pendingGenerationUpdates.set(sessionId, task)
  void task.finally(() => {
    if (pendingGenerationUpdates.get(sessionId) === task) {
      pendingGenerationUpdates.delete(sessionId)
    }
  })
  return task.then(() => succeeded)
}

export function flushDebouncedGenerationUpdate(sessionId: string): Promise<boolean> {
  const timer = debouncedGenerationTimersBySession.get(sessionId)
  if (timer !== undefined) {
    clearTimeout(timer)
    debouncedGenerationTimersBySession.delete(sessionId)
  }
  const queued = debouncedGenerationPatchesBySession.get(sessionId)
  const shouldRefresh = debouncedGenerationRefreshBySession.get(sessionId) ?? false
  debouncedGenerationPatchesBySession.delete(sessionId)
  debouncedGenerationRefreshBySession.delete(sessionId)
  if (!queued || Object.keys(queued).length === 0) {
    return Promise.resolve(true)
  }
  return enqueueSessionGenerationPatch(sessionId, queued, shouldRefresh)
}

export function minimumOutputTokensForThinking(
  patch: Partial<SessionGenerationSettings> = {}
): number {
  const caps = activeModelCapabilities()
  const range = caps.thinkingBudgetRange
  if (caps.effortOptions.length > 0) {
    const effort = parseThinkingEffort(patch.reasoningEffort) ?? thinkingEffort()
    if (effort === 'off') return 0
    // Mixed models can show a default budget that is never sent with effort.
    const session = activeGenerationOwnerId
      ? sessionGenerationById()[activeGenerationOwnerId]
      : null
    const saved = session
      ? session.hasExplicitThinkingBudget
        ? session.thinkingBudget
        : null
      : draftGenerationOverrides().thinkingBudget
    const budget =
      (patch.thinkingBudget === undefined ? saved : patch.thinkingBudget) ??
      caps.configuredThinkingBudget
    if (budget === 0) return 0
    if (!budget || budget < 0) return range.minOutputTokensForEffort ?? 0
    return range.minOutputTokens ?? range.minOutputTokensForEffort ?? 0
  }
  const budget = patch.thinkingBudget === undefined ? thinkingBudgetSetting() : patch.thinkingBudget
  return (budget ?? 0) > 0 ? (range.minOutputTokens ?? 0) : 0
}

export async function updateActiveGenerationSettings(
  sessionId: string | null,
  patch: Partial<SessionGenerationSettings>,
  options?: { debounceMs?: number; refreshCapabilities?: boolean }
): Promise<boolean> {
  if (
    patch.thinkingBudget !== undefined ||
    patch.reasoningEffort !== undefined ||
    patch.maxTokens !== undefined
  ) {
    const min = minimumOutputTokensForThinking(patch)
    if (min && (patch.maxTokens ?? maxTokensSetting()) < min) {
      if (activeModelCapabilities().maxTokensLimit < min) return false
      patch = { ...patch, maxTokens: min }
    }
  }
  const localPatch: Partial<GenerationSettingsState> = {}
  if (typeof patch.temperature === 'number' && Number.isFinite(patch.temperature)) {
    localPatch.temperature = patch.temperature
  }
  if (typeof patch.maxTokens === 'number' && Number.isFinite(patch.maxTokens)) {
    localPatch.maxTokens = patch.maxTokens
  }
  if (typeof patch.contextLength === 'number' && Number.isFinite(patch.contextLength)) {
    localPatch.contextLength = patch.contextLength
  }
  if (typeof patch.systemPrompt === 'string') {
    localPatch.systemPrompt = patch.systemPrompt
  }
  if (patch.reasoningEffort !== undefined) {
    const parsed = parseThinkingEffort(patch.reasoningEffort)
    if (parsed) {
      localPatch.thinkingEffort = parsed
      localPatch.hasExplicitReasoningEffort = true
    }
  }
  if (patch.thinkingBudget !== undefined) {
    localPatch.thinkingBudget =
      typeof patch.thinkingBudget === 'number' ? patch.thinkingBudget : null
    localPatch.hasExplicitThinkingBudget = patch.thinkingBudget !== null
  }

  if (!sessionId) {
    activeGenerationOwnerId = null
    applyGenerationStateToSignals(localPatch)
    draftGenerationOverrides.update((prev) => ({ ...prev, ...patch }))
    if (options?.refreshCapabilities) {
      void refreshActiveModelCapabilities()
    }
    return true
  }

  const cachedMap = sessionGenerationById()
  if (!confirmedGenerationBySession.has(sessionId)) {
    const baseline: GenerationSettingsState = cachedMap[sessionId] ?? {
      temperature: temperatureSetting(),
      maxTokens: maxTokensSetting(),
      contextLength: contextLengthSetting(),
      systemPrompt: systemPromptSetting(),
      thinkingEffort: thinkingEffort(),
      thinkingBudget: thinkingBudgetSetting()
    }
    confirmedGenerationBySession.set(sessionId, baseline)
  }

  activeGenerationOwnerId = sessionId
  applyGenerationStateToSignals(localPatch)
  recordSessionGenerationUpdate(sessionId, localPatch)

  const debounceMs = options?.debounceMs ?? 0
  if (debounceMs > 0) {
    // Invalidate an in-flight response or rollback as soon as the edit is visible.
    bumpSessionGenerationWriteSeq(sessionId)
    const merged: Partial<SessionGenerationSettings> = {
      ...(debouncedGenerationPatchesBySession.get(sessionId) ?? {}),
      ...patch
    }
    debouncedGenerationPatchesBySession.set(sessionId, merged)
    if (options?.refreshCapabilities) {
      debouncedGenerationRefreshBySession.set(sessionId, true)
    }
    const existingTimer = debouncedGenerationTimersBySession.get(sessionId)
    if (existingTimer !== undefined) {
      clearTimeout(existingTimer)
    }
    const timer = setTimeout(() => {
      void flushDebouncedGenerationUpdate(sessionId)
    }, debounceMs)
    debouncedGenerationTimersBySession.set(sessionId, timer)
    return true
  }

  const existingTimer = debouncedGenerationTimersBySession.get(sessionId)
  if (existingTimer !== undefined) {
    clearTimeout(existingTimer)
    debouncedGenerationTimersBySession.delete(sessionId)
  }
  const pendingDebounced = debouncedGenerationPatchesBySession.get(sessionId) ?? {}
  const pendingRefresh = debouncedGenerationRefreshBySession.get(sessionId) ?? false
  debouncedGenerationPatchesBySession.delete(sessionId)
  debouncedGenerationRefreshBySession.delete(sessionId)
  const mergedPatch: Partial<SessionGenerationSettings> = { ...pendingDebounced, ...patch }
  return await enqueueSessionGenerationPatch(
    sessionId,
    mergedPatch,
    Boolean(options?.refreshCapabilities || pendingRefresh)
  )
}

export async function setActiveSessionModel(
  sessionId: string | null,
  providerId: string,
  modelId: string
): Promise<boolean> {
  if (!sessionId) {
    if (selectedProviderId() !== providerId || selectedModelId() !== modelId) {
      draftGenerationOverrides.update((prev) => {
        if (prev.reasoningEffort === undefined && prev.thinkingBudget === undefined) {
          return prev
        }
        const next = { ...prev }
        delete next.reasoningEffort
        delete next.thinkingBudget
        return next
      })
    }
    selectModel(providerId, modelId, true)
    return true
  }

  const prevConfirmed =
    confirmedModelBySession.get(sessionId) ??
    (() => {
      const existing = sessions().find((s) => s.id === sessionId)
      return {
        providerId: existing?.providerId ?? selectedProviderId(),
        modelId: existing?.modelId ?? selectedModelId()
      }
    })()
  if (!confirmedModelBySession.has(sessionId)) {
    confirmedModelBySession.set(sessionId, prevConfirmed)
  }

  const writeSeq = bumpSessionModelWriteSeq(sessionId)
  selectModel(providerId, modelId, true, { deferCapabilities: true })
  sessions.update((list) =>
    list.map((s) => (s.id === sessionId ? { ...s, providerId, modelId } : s))
  )

  if (coreStatus().state !== 'ready') {
    confirmedModelBySession.set(sessionId, { providerId, modelId })
    void refreshActiveModelCapabilities(providerId, modelId)
    return true
  }

  const previousChain = pendingModelUpdates.get(sessionId) ?? Promise.resolve()
  let succeeded = true
  const task = previousChain
    .catch(() => {})
    .then(async () => {
      try {
        await createSessionClient().setSessionModel(sessionId, providerId, modelId)
        confirmedModelBySession.set(sessionId, { providerId, modelId })
        if (modelWriteSeqBySession.get(sessionId) === writeSeq && activeSessionId() === sessionId) {
          await hydrateSessionGenerationSettings(sessionId, { skipPendingModelWait: true })
          if (activeSessionId() === sessionId) {
            await refreshActiveModelCapabilities(providerId, modelId)
          }
        }
      } catch (error) {
        succeeded = false
        if (modelWriteSeqBySession.get(sessionId) === writeSeq) {
          const rollback = confirmedModelBySession.get(sessionId) ?? prevConfirmed
          sessions.update((list) =>
            list.map((s) =>
              s.id === sessionId
                ? { ...s, providerId: rollback.providerId, modelId: rollback.modelId }
                : s
            )
          )
          if (activeSessionId() === sessionId) {
            selectModel(rollback.providerId, rollback.modelId, false)
          }
        }
        pushToast({
          title: tr('common.error.operationFailed'),
          description: error instanceof Error ? error.message : String(error),
          tone: 'error',
          durationMs: 3200
        })
      }
    })
  pendingModelUpdates.set(sessionId, task)
  void task.finally(() => {
    if (pendingModelUpdates.get(sessionId) === task) {
      pendingModelUpdates.delete(sessionId)
    }
  })
  await task
  return succeeded
}

export async function refreshActiveModelCapabilities(
  providerId = selectedProviderId(),
  modelId = selectedModelId()
): Promise<void> {
  if (!providerId || !modelId) {
    activeModelCapabilities.set(DEFAULT_CAPABILITY_BOUNDS)
    return
  }
  if (coreStatus().state !== 'ready') {
    const info = availableModels().find((m) => m.providerId === providerId && m.id === modelId)
    const supportsReasoning = Boolean(info?.reasoning)
    activeModelCapabilities.set({
      ...DEFAULT_CAPABILITY_BOUNDS,
      supportsReasoning,
      effortOptions: supportsReasoning ? ['off', 'low', 'medium', 'high'] : []
    })
    return
  }
  const seq = ++capabilityReqSeq
  const explicitReasoningEnabled = resolveExplicitReasoningEnabledForQuery()
  activeModelCapabilities.update((prev) => ({ ...prev, loading: true }))
  try {
    const modelClient = createModelClient()
    const [capsRes, cfgRes] = await Promise.allSettled([
      modelClient.getCapabilities({
        providerId,
        modelId,
        ...(explicitReasoningEnabled !== undefined
          ? { reasoningEnabled: explicitReasoningEnabled }
          : {})
      }),
      modelClient.getModelConfig(modelId, providerId)
    ])
    if (seq !== capabilityReqSeq) return
    const caps = capsRes.status === 'fulfilled' ? capsRes.value : null
    const cfg = cfgRes.status === 'fulfilled' ? cfgRes.value : null

    const portrait = caps?.reasoningPortrait ?? null
    const supportsReasoning = Boolean(caps?.supportsReasoning)
    const reasoningMode = portrait?.mode

    let effortOptions: ThinkingEffortOption[] = []
    if (supportsReasoning && portrait && reasoningMode !== 'budget' && reasoningMode !== 'fixed') {
      const rawOptions = getReasoningEffortOptions(portrait)
      effortOptions = rawOptions
        .filter(isReasoningEffort)
        .map((opt) => (opt === 'none' ? 'off' : (opt as ThinkingEffortOption)))
      if (
        effortOptions.length > 0 &&
        portrait.defaultEnabled === false &&
        !effortOptions.includes('off')
      ) {
        effortOptions = ['off', ...effortOptions]
      }
    }

    const portraitBudget = portrait?.budget
    const rangeFromCaps = caps?.thinkingBudgetRange ?? {}
    const thinkingBudgetRange: ThinkingBudgetBounds = {
      ...(rangeFromCaps.minOutputTokens ? { minOutputTokens: rangeFromCaps.minOutputTokens } : {}),
      ...(rangeFromCaps.minOutputTokensForEffort
        ? { minOutputTokensForEffort: rangeFromCaps.minOutputTokensForEffort }
        : {}),
      ...(typeof (portraitBudget?.min ?? rangeFromCaps.min) === 'number'
        ? { min: portraitBudget?.min ?? rangeFromCaps.min }
        : {}),
      ...(typeof (portraitBudget?.max ?? rangeFromCaps.max) === 'number'
        ? { max: portraitBudget?.max ?? rangeFromCaps.max }
        : {}),
      ...(typeof (portraitBudget?.default ?? rangeFromCaps.default) === 'number'
        ? { default: portraitBudget?.default ?? rangeFromCaps.default }
        : {}),
      ...(typeof portraitBudget?.auto === 'number' ? { auto: portraitBudget.auto } : {}),
      ...(typeof portraitBudget?.off === 'number' ? { off: portraitBudget.off } : {})
    }
    const supportsThinkingBudget =
      supportsReasoning &&
      (hasThinkingBudgetSupport(portrait) ||
        reasoningMode === 'budget' ||
        (effortOptions.length === 0 &&
          reasoningMode !== 'fixed' &&
          reasoningMode !== 'level' &&
          Object.keys(thinkingBudgetRange).length > 0))

    const defaultReasoningEnabled =
      caps?.requestPolicy?.reasoning?.mode === 'fixed'
        ? Boolean(caps.requestPolicy.reasoning.value)
        : portrait?.defaultEnabled === true
    const defaultReasoningEffort =
      parseThinkingEffort(caps?.reasoningEffortDefault ?? getReasoningEffortDefault(portrait)) ??
      undefined
    const defaultToolMode = normalizeToolModeOverride(caps?.defaultToolMode) ?? undefined
    const defaultTemperature =
      typeof cfg?.temperature === 'number' && Number.isFinite(cfg.temperature)
        ? cfg.temperature
        : 0.6

    let temperatureMode: ActiveModelCapabilityBounds['temperatureMode'] = 'editable'
    let fixedTemperature: number | undefined
    const tempPolicy = caps?.requestPolicy?.temperature
    if (tempPolicy?.mode === 'fixed' && typeof tempPolicy.value === 'number') {
      temperatureMode = 'fixed'
      fixedTemperature = tempPolicy.value
    } else if (
      tempPolicy?.mode === 'omit' ||
      caps?.supportsTemperatureControl === false ||
      caps?.temperatureCapability === false
    ) {
      temperatureMode = 'unsupported'
    }

    const maxTokensLimit =
      typeof cfg?.maxTokens === 'number' && cfg.maxTokens > 0 ? cfg.maxTokens : 32768
    const contextLengthLimit =
      typeof cfg?.contextLength === 'number' && cfg.contextLength > 0 ? cfg.contextLength : 128000
    const speechRecognition = Boolean(cfg?.speechRecognition)

    const nextCaps: ActiveModelCapabilityBounds = {
      loading: false,
      supportsReasoning,
      reasoningMode,
      effortOptions,
      supportsThinkingBudget,
      thinkingBudgetRange,
      defaultReasoningEnabled,
      defaultReasoningEffort,
      configuredReasoningEffort: parseThinkingEffort(cfg?.reasoningEffort) ?? undefined,
      configuredThinkingBudget: cfg?.thinkingBudget,
      defaultToolMode,
      defaultTemperature,
      temperatureMode,
      fixedTemperature,
      maxTokensLimit,
      contextLengthLimit,
      speechRecognition
    }
    activeModelCapabilities.set(nextCaps)

    const activeGen = activeGenerationOwnerId
      ? sessionGenerationById()[activeGenerationOwnerId]
      : undefined
    const draft = draftGenerationOverrides()
    const hasExplicitEffort = activeGenerationOwnerId
      ? Boolean(activeGen?.hasExplicitReasoningEffort)
      : draft.reasoningEffort !== undefined
    if (!hasExplicitEffort) {
      const resolvedDefault = resolveDefaultThinkingEffort(nextCaps)
      thinkingEffort.set(resolvedDefault)
      if (activeGenerationOwnerId && activeGen) {
        sessionGenerationById.update((map) => ({
          ...map,
          [activeGenerationOwnerId!]: { ...activeGen, thinkingEffort: resolvedDefault }
        }))
      }
    } else if (effortOptions.length > 0 && !effortOptions.includes(thinkingEffort())) {
      const resolvedDefault = resolveDefaultThinkingEffort(nextCaps)
      thinkingEffort.set(resolvedDefault)
    }

    const hasExplicitBudget = activeGenerationOwnerId
      ? Boolean(activeGen?.hasExplicitThinkingBudget)
      : draft.thinkingBudget !== undefined
    if (!hasExplicitBudget) {
      const resolvedBudget = resolveDefaultThinkingBudget(nextCaps)
      thinkingBudgetSetting.set(resolvedBudget)
      if (activeGenerationOwnerId && activeGen) {
        sessionGenerationById.update((map) => ({
          ...map,
          [activeGenerationOwnerId!]: {
            ...map[activeGenerationOwnerId!],
            thinkingBudget: resolvedBudget
          }
        }))
      }
    } else if (thinkingBudgetSetting() === 0 && !canDisableThinkingBudget(nextCaps)) {
      const resolvedBudget = resolveDefaultThinkingBudget(nextCaps)
      thinkingBudgetSetting.set(resolvedBudget)
      if (activeGenerationOwnerId && activeGen) {
        sessionGenerationById.update((map) => ({
          ...map,
          [activeGenerationOwnerId!]: {
            ...map[activeGenerationOwnerId!],
            thinkingBudget: resolvedBudget
          }
        }))
      }
    }

    if (fixedTemperature !== undefined) {
      temperatureSetting.set(fixedTemperature)
    } else if (!activeGenerationOwnerId && draft.temperature === undefined) {
      temperatureSetting.set(defaultTemperature)
    }
    if (!activeGenerationOwnerId && draft.maxTokens === undefined) {
      maxTokensSetting.set(maxTokensLimit)
    } else if (maxTokensSetting() > maxTokensLimit) {
      maxTokensSetting.set(maxTokensLimit)
    }
    if (!activeGenerationOwnerId && draft.contextLength === undefined) {
      contextLengthSetting.set(contextLengthLimit)
    }
  } catch {
    if (seq === capabilityReqSeq) {
      activeModelCapabilities.update((prev) => ({ ...prev, loading: false }))
    }
  }
}

export async function getConfigurableAgentToolDefinitions(options: {
  conversationId?: string | null
  agentWorkspacePath?: string | null
  chatMode?: 'agent' | 'acp agent'
  supportsVision?: boolean
  toolMode?: ToolMode
  agentId?: string
  providerId?: string
  modelId?: string
}): Promise<MCPToolDefinition[]> {
  const conversationId = options.conversationId?.trim() || undefined
  const draftToolMode = options.toolMode ?? resolvedActiveToolMode()
  const draftAgentId = (options.agentId ?? selectedAgent().id)?.trim() || undefined
  const draftProviderId = (options.providerId ?? selectedProviderId())?.trim() || undefined
  const draftModelId = (options.modelId ?? selectedModelId())?.trim() || undefined

  return await createToolClient().getConfigurableAgentToolDefinitions({
    chatMode: options.chatMode ?? 'agent',
    agentWorkspacePath: options.agentWorkspacePath ?? null,
    ...(options.supportsVision !== undefined ? { supportsVision: options.supportsVision } : {}),
    ...(conversationId
      ? { conversationId }
      : {
          toolMode: draftToolMode,
          ...(draftAgentId ? { agentId: draftAgentId } : {}),
          ...(draftProviderId ? { providerId: draftProviderId } : {}),
          ...(draftModelId ? { modelId: draftModelId } : {})
        })
  })
}

function normalizeAcpCommands(
  raw: ReadonlyArray<{ name: string; description?: string; input?: { hint: string } | null }>
): AcpSlashCommandItem[] {
  const result: AcpSlashCommandItem[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    const name = item?.name?.trim()
    if (!name || seen.has(name)) continue
    seen.add(name)
    result.push({
      name,
      description: typeof item.description === 'string' ? item.description : '',
      ...(item.input !== undefined ? { input: item.input } : {})
    })
  }
  return result
}

function isActiveAcpTargetSession(
  sessionId: string | null | undefined,
  agentId?: string,
  workdir?: string
): boolean {
  const activeSid = activeSessionId()
  if (activeSid !== null) {
    return Boolean(sessionId && sessionId === activeSid)
  }
  const currentAgent = selectedAgent()
  if (currentAgent.type !== 'acp') return false
  const draftSid = acpDraftSessionId()
  if (draftSid !== null) {
    return Boolean(sessionId && sessionId === draftSid)
  }
  if (!agentId || agentId !== currentAgent.id) return false
  if (acpWarmupAgentId !== agentId) return false
  if (workdir !== undefined && acpWarmupProjectDir && workdir.trim() !== acpWarmupProjectDir) {
    return false
  }
  return true
}

function discardAbandonedAcpDraft(sessionId: string | null | undefined): void {
  const sid = sessionId?.trim()
  if (!sid || sid === activeSessionId()) return
  if (coreStatus().state !== 'ready') return
  const client = createSessionClient()
  if (typeof client.discardDraftSession !== 'function') return
  void client.discardDraftSession(sid).catch(() => {})
}

function syncActiveAcpViewForSession(sessionId: string | null): void {
  if (sessionId === null) {
    const draftSid = acpDraftSessionId()
    if (selectedAgent().type !== 'acp' || !draftSid) {
      acpConfigOptions.set([])
      acpSessionCommands.set([])
      acpConfigStatus.set(acpConfigLoading() ? 'loading' : 'idle')
      acpConfigError.set(null)
      return
    }
    const opts = acpConfigOptionsBySession()[draftSid] ?? []
    const cmds = acpSessionCommandsBySession()[draftSid] ?? []
    const st = acpConfigStatusBySession()[draftSid] ?? (opts.length > 0 ? 'ready' : 'idle')
    acpConfigOptions.set(opts)
    acpSessionCommands.set(cmds)
    acpConfigStatus.set(st)
    acpConfigError.set(null)
    return
  }

  const opts = acpConfigOptionsBySession()[sessionId] ?? []
  const cmds = acpSessionCommandsBySession()[sessionId] ?? []
  const st = acpConfigStatusBySession()[sessionId] ?? (opts.length > 0 ? 'ready' : 'idle')
  acpConfigOptions.set(opts)
  acpSessionCommands.set(cmds)
  acpConfigStatus.set(st)
  acpConfigError.set(null)
  acpAuthChallenge.set(null)
}

onActiveSessionChange((nextSessionId) => {
  acpActiveSessionOwnerId = nextSessionId
  syncActiveAcpViewForSession(nextSessionId)
})

export function clearAcpAuthChallengeForAgent(agentId?: string | null): void {
  const current = acpAuthChallenge()
  if (!current) return
  if (!agentId || current.agentId === agentId) {
    acpAuthChallenge.set(null)
  }
}

export function applyAcpConfigOptionsReady(payload: {
  conversationId?: string
  agentId: string
  workdir: string
  configState: {
    source: 'configOptions' | 'legacy'
    options: AcpConfigOptionItem[]
  }
  version: number
}): void {
  const sid = payload.conversationId?.trim() || null
  const nextOptions = Array.isArray(payload.configState?.options)
    ? (payload.configState.options as AcpConfigOptionItem[])
    : []
  const nextStatus: AcpConfigStatus = nextOptions.length > 0 ? 'ready' : 'unsupported'

  if (sid) {
    const prevVersion = acpConfigVersionBySession.get(sid) ?? -1
    if (typeof payload.version === 'number' && payload.version < prevVersion) {
      return
    }
    if (typeof payload.version === 'number') {
      acpConfigVersionBySession.set(sid, payload.version)
    }
    acpConfigEventSeqBySession.set(sid, (acpConfigEventSeqBySession.get(sid) ?? 0) + 1)
    acpConfigOptionsBySession.update((map) => ({ ...map, [sid]: nextOptions }))
    acpConfigStatusBySession.update((map) => ({ ...map, [sid]: nextStatus }))
  }

  if (isActiveAcpTargetSession(sid, payload.agentId, payload.workdir)) {
    acpConfigOptions.set(nextOptions)
    acpConfigStatus.set(nextStatus)
    acpConfigError.set(null)
  }
}

export function applyAcpModesReady(payload: {
  conversationId?: string
  agentId: string
  workdir: string
  current: string
  available: Array<{ id: string; name: string; description: string }>
  version: number
}): void {
  const sid = payload.conversationId?.trim() || null
  if (sid) {
    const prevVersion = acpConfigVersionBySession.get(sid) ?? -1
    if (typeof payload.version === 'number' && payload.version < prevVersion) {
      return
    }
    if (typeof payload.version === 'number') {
      acpConfigVersionBySession.set(sid, payload.version)
    }
  }

  const available = Array.isArray(payload.available) ? payload.available : []
  const modeOption: AcpConfigOptionItem = {
    id: 'mode',
    label: 'Mode',
    type: 'select',
    category: 'mode',
    currentValue: payload.current,
    options: available.map((entry) => ({
      value: entry.id,
      label: entry.name || entry.id,
      description: entry.description || null
    }))
  }

  const mergeModeOption = (existing: AcpConfigOptionItem[]): AcpConfigOptionItem[] => {
    const idx = existing.findIndex((opt) => opt.id === 'mode' || opt.category === 'mode')
    if (idx === -1) {
      return available.length > 0 || payload.current ? [...existing, modeOption] : existing
    }
    const prev = existing[idx]
    const merged: AcpConfigOptionItem = {
      ...prev,
      currentValue: payload.current || prev.currentValue,
      options: available.length > 0 ? modeOption.options : prev.options
    }
    const next = [...existing]
    next[idx] = merged
    return next
  }

  if (sid) {
    const currentList = acpConfigOptionsBySession()[sid] ?? []
    const nextOptions = mergeModeOption(currentList)
    const nextStatus: AcpConfigStatus = nextOptions.length > 0 ? 'ready' : 'unsupported'
    acpConfigEventSeqBySession.set(sid, (acpConfigEventSeqBySession.get(sid) ?? 0) + 1)
    acpConfigOptionsBySession.update((map) => ({ ...map, [sid]: nextOptions }))
    acpConfigStatusBySession.update((map) => ({ ...map, [sid]: nextStatus }))
    if (isActiveAcpTargetSession(sid, payload.agentId, payload.workdir)) {
      acpConfigOptions.set(nextOptions)
      acpConfigStatus.set(nextStatus)
      acpConfigError.set(null)
    }
    return
  }

  if (isActiveAcpTargetSession(null, payload.agentId, payload.workdir)) {
    const nextOptions = mergeModeOption(acpConfigOptions())
    acpConfigOptions.set(nextOptions)
    acpConfigStatus.set(nextOptions.length > 0 ? 'ready' : 'unsupported')
    acpConfigError.set(null)
  }
}

export function applyAcpCommandsReady(payload: {
  conversationId: string
  agentId: string
  commands: Array<{
    name: string
    description: string
    input?: { hint: string } | null
  }>
  version: number
}): void {
  const sid = payload.conversationId?.trim()
  if (!sid) return
  const prevVersion = acpCommandsVersionBySession.get(sid) ?? -1
  if (typeof payload.version === 'number' && payload.version < prevVersion) {
    return
  }
  if (typeof payload.version === 'number') {
    acpCommandsVersionBySession.set(sid, payload.version)
  }
  const normalized = normalizeAcpCommands(Array.isArray(payload.commands) ? payload.commands : [])
  acpCommandsEventSeqBySession.set(sid, (acpCommandsEventSeqBySession.get(sid) ?? 0) + 1)
  acpSessionCommandsBySession.update((map) => ({ ...map, [sid]: normalized }))

  if (isActiveAcpTargetSession(sid, payload.agentId)) {
    acpSessionCommands.set(normalized)
  }
}

export function cancelAcpWarmup(options?: {
  deferSignals?: boolean
  discardRemote?: boolean
}): void {
  const seq = ++acpWarmupSeq
  const abandonedDraftId = acpDraftOwner?.sessionId ?? acpDraftSessionId()
  acpWarmupAgentId = null
  acpWarmupProjectDir = ''
  acpDraftOwner = null
  if (options?.discardRemote && abandonedDraftId) {
    discardAbandonedAcpDraft(abandonedDraftId)
  }
  const resetSignals = () => {
    acpDraftSessionId.set(null)
    acpConfigOptions.set([])
    acpSessionCommands.set([])
    acpConfigLoading.set(false)
    acpConfigStatus.set('idle')
    acpConfigError.set(null)
    acpAuthChallenge.set(null)
  }
  if (options?.deferSignals) {
    queueMicrotask(() => {
      if (acpWarmupSeq !== seq) return
      resetSignals()
    })
    return
  }
  resetSignals()
}

export function getMatchingAcpDraftSession(
  agentId: string,
  projectDir: string | null
): { sessionId: string; permissionMode: PermissionModeOption } | null {
  const draftId = acpDraftSessionId()
  if (!draftId) return null
  if (!acpDraftOwner || acpDraftOwner.sessionId !== draftId) return null
  if (acpDraftOwner.agentId !== agentId) return null
  const normalizedDir = projectDir?.trim() || ''
  if (acpDraftOwner.projectDir !== normalizedDir) return null
  return {
    sessionId: draftId,
    permissionMode: acpDraftOwner.permissionMode
  }
}

export function clearAcpDraftSession(sessionId?: string | null): void {
  if (sessionId && acpDraftSessionId() !== sessionId) return
  acpDraftOwner = null
  acpDraftSessionId.set(null)
  if (sessionId) {
    acpActiveSessionOwnerId = sessionId
  }
}

export async function ensureAcpComposerState(options: {
  agentId: string
  projectDir: string | null
  sessionId: string | null
}): Promise<void> {
  if (coreStatus().state !== 'ready') return
  if (options.sessionId === null) {
    const currentAgent = selectedAgent()
    if (
      activeSessionId() !== null ||
      currentAgent.id !== options.agentId ||
      currentAgent.type !== 'acp'
    ) {
      return
    }
  }
  const seq = ++acpWarmupSeq
  const isCurrentTarget = (): boolean => {
    if (seq !== acpWarmupSeq) return false
    if (options.sessionId === null) {
      const currentAgent = selectedAgent()
      if (
        activeSessionId() !== null ||
        currentAgent.id !== options.agentId ||
        currentAgent.type !== 'acp'
      ) {
        return false
      }
    } else if (activeSessionId() !== null && activeSessionId() !== options.sessionId) {
      return false
    }
    return true
  }
  const cleanProjectDir = options.projectDir?.trim() || ''
  const agentChanged = acpWarmupAgentId !== options.agentId
  const sessionChanged = acpActiveSessionOwnerId !== options.sessionId
  const projectChanged =
    options.sessionId === null &&
    acpDraftOwner !== null &&
    (acpDraftOwner.agentId !== options.agentId || acpDraftOwner.projectDir !== cleanProjectDir)
  acpWarmupAgentId = options.agentId
  acpWarmupProjectDir = cleanProjectDir
  acpActiveSessionOwnerId = options.sessionId

  if (options.sessionId !== null) {
    const staleDraftId = acpDraftOwner?.sessionId ?? acpDraftSessionId()
    if (staleDraftId && staleDraftId !== options.sessionId) {
      discardAbandonedAcpDraft(staleDraftId)
    }
    acpDraftOwner = null
    acpDraftSessionId.set(null)
    acpAuthChallenge.set(null)
    if (sessionChanged || agentChanged) {
      const cachedOpts = acpConfigOptionsBySession()[options.sessionId] ?? []
      const cachedCmds = acpSessionCommandsBySession()[options.sessionId] ?? []
      acpConfigOptions.set(cachedOpts)
      acpSessionCommands.set(cachedCmds)
    }
  } else if (agentChanged || projectChanged || sessionChanged) {
    const staleDraftId = acpDraftOwner?.sessionId ?? acpDraftSessionId()
    if (staleDraftId && (agentChanged || projectChanged)) {
      discardAbandonedAcpDraft(staleDraftId)
    }
    acpDraftOwner = null
    acpDraftSessionId.set(null)
    acpConfigOptions.set([])
    acpSessionCommands.set([])
    acpAuthChallenge.set(null)
  }

  acpConfigLoading.set(true)
  acpConfigStatus.set('loading')
  acpConfigError.set(null)
  try {
    const client = createSessionClient()
    let targetSessionId = options.sessionId
    if (!targetSessionId) {
      if (!cleanProjectDir) {
        acpDraftOwner = null
        acpDraftSessionId.set(null)
        acpConfigOptions.set([])
        acpSessionCommands.set([])
        acpAuthChallenge.set(null)
        acpConfigStatus.set('idle')
        return
      }
      const requestedPermissionMode = permissionMode()
      const draft = await client.ensureAcpDraftSession({
        agentId: options.agentId,
        projectDir: cleanProjectDir,
        permissionMode: requestedPermissionMode
      })
      const createdDraftId = draft?.session?.id ?? null
      if (!isCurrentTarget()) {
        if (createdDraftId) {
          discardAbandonedAcpDraft(createdDraftId)
        }
        return
      }
      targetSessionId = createdDraftId
      acpDraftSessionId.set(targetSessionId)
      acpDraftOwner = targetSessionId
        ? {
            sessionId: targetSessionId,
            agentId: options.agentId,
            projectDir: cleanProjectDir,
            permissionMode: requestedPermissionMode
          }
        : null
      if (draft?.status === 'auth_required') {
        const challenge = draft.challenge as
          | (Partial<AcpAuthChallenge> & {
              message?: string | null
              authUrl?: string | null
              description?: string | null
              status?: 'ready' | 'auth_required' | 'unsupported'
            })
          | undefined
        acpAuthChallenge.set({
          id: challenge?.id,
          agentId: challenge?.agentId ?? options.agentId,
          agentName: challenge?.agentName,
          workdir: challenge?.workdir ?? cleanProjectDir,
          methods: Array.isArray(challenge?.methods) ? challenge.methods : [],
          origin: challenge?.origin,
          sessionId: challenge?.sessionId ?? targetSessionId ?? undefined,
          status: challenge?.status ?? 'auth_required',
          message: challenge?.message ?? challenge?.description ?? null,
          authUrl: challenge?.authUrl ?? null
        })
        acpConfigOptions.set([])
        acpSessionCommands.set([])
        acpConfigStatus.set('idle')
        return
      }
      acpAuthChallenge.set(null)
    } else {
      acpDraftOwner = null
      acpDraftSessionId.set(null)
      acpAuthChallenge.set(null)
    }

    if (!targetSessionId) {
      acpConfigOptions.set([])
      acpSessionCommands.set([])
      acpConfigStatus.set('idle')
      return
    }

    const configEventSeqBeforeFetch = acpConfigEventSeqBySession.get(targetSessionId) ?? 0
    const commandsEventSeqBeforeFetch = acpCommandsEventSeqBySession.get(targetSessionId) ?? 0

    const [cfgRes, cmdRes] = await Promise.allSettled([
      client.getAcpSessionConfigOptions(targetSessionId),
      client.getAcpSessionCommands(targetSessionId)
    ])
    if (!isCurrentTarget()) return

    const hasNewerConfigEvent =
      (acpConfigEventSeqBySession.get(targetSessionId) ?? 0) > configEventSeqBeforeFetch
    const hasNewerCommandsEvent =
      (acpCommandsEventSeqBySession.get(targetSessionId) ?? 0) > commandsEventSeqBeforeFetch

    if (hasNewerConfigEvent) {
      const liveOpts = acpConfigOptionsBySession()[targetSessionId] ?? []
      const liveStatus =
        acpConfigStatusBySession()[targetSessionId] ??
        (liveOpts.length > 0 ? 'ready' : 'unsupported')
      acpConfigOptions.set(liveOpts)
      acpConfigStatus.set(liveStatus)
    } else if (cfgRes.status === 'fulfilled') {
      const fetchedOptions = Array.isArray(cfgRes.value?.options)
        ? (cfgRes.value.options as AcpConfigOptionItem[])
        : []
      const existingCached = acpConfigOptionsBySession()[targetSessionId]
      const finalOptions =
        fetchedOptions.length > 0
          ? fetchedOptions
          : Array.isArray(existingCached) && existingCached.length > 0
            ? existingCached
            : []
      const nextStatus: AcpConfigStatus = finalOptions.length > 0 ? 'ready' : 'unsupported'
      acpConfigOptionsBySession.update((map) => ({ ...map, [targetSessionId!]: finalOptions }))
      acpConfigStatusBySession.update((map) => ({ ...map, [targetSessionId!]: nextStatus }))
      acpConfigOptions.set(finalOptions)
      acpConfigStatus.set(nextStatus)
    } else {
      const errMsg =
        cfgRes.reason instanceof Error ? cfgRes.reason.message : String(cfgRes.reason ?? '')
      acpConfigOptions.set([])
      acpConfigStatus.set('error')
      acpConfigError.set(errMsg || tr('common.error.requestFailed'))
    }

    if (hasNewerCommandsEvent) {
      acpSessionCommands.set(acpSessionCommandsBySession()[targetSessionId] ?? [])
    } else if (cmdRes.status === 'fulfilled' && Array.isArray(cmdRes.value)) {
      const normalizedCmds = normalizeAcpCommands(cmdRes.value)
      acpSessionCommandsBySession.update((map) => ({ ...map, [targetSessionId!]: normalizedCmds }))
      acpSessionCommands.set(normalizedCmds)
    } else {
      const cachedCmds = acpSessionCommandsBySession()[targetSessionId] ?? []
      acpSessionCommands.set(cachedCmds)
    }
  } catch (error) {
    if (isCurrentTarget()) {
      acpConfigOptions.set([])
      acpSessionCommands.set([])
      acpConfigStatus.set('error')
      acpConfigError.set(error instanceof Error ? error.message : String(error))
    }
  } finally {
    if (seq === acpWarmupSeq) {
      acpConfigLoading.set(false)
    }
  }
}

export async function setAcpComposerOption(
  sessionId: string | null,
  configId: string,
  value: string | boolean
): Promise<boolean> {
  const targetId = sessionId || acpDraftSessionId()
  if (!targetId || coreStatus().state !== 'ready') return false

  const writeSeq = (acpOptionWriteSeqBySession.get(targetId) ?? 0) + 1
  acpOptionWriteSeqBySession.set(targetId, writeSeq)

  try {
    const nextState = await createSessionClient().setAcpSessionConfigOption(
      targetId,
      configId,
      value
    )
    if (acpOptionWriteSeqBySession.get(targetId) !== writeSeq) {
      return false
    }
    if (!nextState || !Array.isArray(nextState.options)) {
      if (isActiveAcpTargetSession(targetId)) {
        acpConfigError.set(tr('common.error.operationFailed'))
      }
      pushToast({
        title: tr('common.error.operationFailed'),
        tone: 'error',
        durationMs: 3200
      })
      return false
    }

    const confirmedOptions = nextState.options as AcpConfigOptionItem[]
    const nextStatus: AcpConfigStatus = confirmedOptions.length > 0 ? 'ready' : 'unsupported'
    acpConfigOptionsBySession.update((map) => ({ ...map, [targetId]: confirmedOptions }))
    acpConfigStatusBySession.update((map) => ({ ...map, [targetId]: nextStatus }))
    if (isActiveAcpTargetSession(targetId)) {
      acpConfigOptions.set(confirmedOptions)
      acpConfigStatus.set(nextStatus)
      acpConfigError.set(null)
    }
    return true
  } catch (error) {
    if (acpOptionWriteSeqBySession.get(targetId) === writeSeq) {
      if (isActiveAcpTargetSession(targetId)) {
        acpConfigError.set(error instanceof Error ? error.message : String(error))
      }
    }
    pushToast({
      title: tr('common.error.operationFailed'),
      description: error instanceof Error ? error.message : String(error),
      tone: 'error',
      durationMs: 3200
    })
    return false
  }
}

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
export const allEnabledModels = computed(() => enabledProviders().flatMap((p) => p.models))
export const enabledProviderGroups = computed(() =>
  enabledProviders()
    .map((p) => ({ ...p, models: p.models.filter((m) => isSelectableChatModel(m)) }))
    .filter((p) => p.models.length > 0)
)
export const availableModels = computed(() =>
  enabledProviders().flatMap((p) => p.models.filter((m) => isSelectableChatModel(m)))
)

export type AgentModelRole = 'chat' | 'vision' | 'imageGeneration' | 'judgment'

export function isModelCompatibleWithRole(model: ModelSummary, role: AgentModelRole): boolean {
  if (role === 'imageGeneration') {
    return model.type === ModelType.ImageGeneration
  }
  if (role === 'judgment') {
    return model.type === ModelType.Judgment
  }
  if (role === 'vision') {
    return isSelectableChatModel(model) && Boolean(model.vision)
  }
  return isSelectableChatModel(model)
}

export function getModelsForAgentRole(role: AgentModelRole): ModelSummary[] {
  return allEnabledModels().filter((m) => isModelCompatibleWithRole(m, role))
}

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

export function selectModel(
  providerId: string,
  modelId: string,
  persist = false,
  options?: { deferCapabilities?: boolean }
): void {
  selectedProviderId.set(providerId)
  selectedModelId.set(modelId)
  if (!options?.deferCapabilities) {
    void refreshActiveModelCapabilities(providerId, modelId)
  }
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
  if (model.type && model.type !== ModelType.Chat) return false
  return true
}

function isEnabledCatalogModel(model: { enabled?: boolean }): boolean {
  return model.enabled !== false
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
        for (const snap of snapshots ?? []) {
          if (!Array.isArray(snap.models)) continue
          const models = snap.models
            .filter((m) => isEnabledCatalogModel(m))
            .map((m) => ({
              id: m.id,
              name: m.name || m.id,
              providerId: snap.providerId,
              type: m.type as ModelType | undefined,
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

    const missingEnabledIds = enabled.filter((p) => !catalogByProvider.has(p.id)).map((p) => p.id)

    if (missingEnabledIds.length > 0) {
      const fallbackEntries = await Promise.all(
        missingEnabledIds.map(async (providerId) => {
          try {
            const raw = resolveCatalogModels(await modelClient.getProviderCatalog(providerId))
            const models = raw
              .filter((m) => isEnabledCatalogModel(m))
              .map((m) => ({
                id: m.id,
                name: m.name || m.id,
                providerId,
                type: (m as { type?: ModelType }).type,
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

    const allEnabledChatModels = nextList
      .filter((p) => p.enable)
      .flatMap((p) => p.models.filter((m) => isSelectableChatModel(m)))
    const findModel = (sel?: { providerId?: string; modelId?: string } | null) =>
      sel?.providerId && sel?.modelId
        ? allEnabledChatModels.find((m) => m.providerId === sel.providerId && m.id === sel.modelId)
        : undefined

    const agentCfg = agentCfgRes
    if (
      agentCfg?.permissionMode === 'default' ||
      agentCfg?.permissionMode === 'auto_approve' ||
      agentCfg?.permissionMode === 'full_access'
    ) {
      defaultAgentPermissionMode = agentCfg.permissionMode
      if (activePermissionOwnerId === null && draftPermissionModeOverride === null) {
        permissionMode.set(agentCfg.permissionMode)
      }
    }
    if (Array.isArray(agentCfg?.disabledAgentTools)) {
      defaultAgentDisabledTools = normalizeDisabledAgentToolNames(agentCfg.disabledAgentTools)
      if (!draftDisabledAgentToolsTouched) {
        draftDisabledAgentTools.set([...defaultAgentDisabledTools])
      }
    }
    if (agentCfg && typeof agentCfg.systemPrompt === 'string') {
      defaultAgentSystemPrompt = agentCfg.systemPrompt
      if (
        activeSessionId() === null &&
        activeGenerationOwnerId === null &&
        draftGenerationOverrides().systemPrompt === undefined
      ) {
        systemPromptSetting.set(agentCfg.systemPrompt)
      }
    }
    if (agentCfg && 'defaultToolMode' in agentCfg) {
      defaultAgentToolModeOverride = normalizeToolModeOverride(agentCfg.defaultToolMode)
      if (!draftToolModeTouched) {
        draftToolModeOverride.set(defaultAgentToolModeOverride)
        if (activeSessionId() === null) {
          activeSessionToolModeOverride.set(defaultAgentToolModeOverride)
        }
      }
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
      allEnabledChatModels[0]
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

import { defineAsyncComponent } from 'vue'
import type { DisplayAssistantMessageBlock } from '@/features/chat-page/model/displayMessage'
import { LEGACY_UPDATE_PLAN_TOOL_NAME } from '@/lib/legacyAgentPlan'

export const McpAppView = defineAsyncComponent(() => import('@/components/mcp/McpAppView.vue'))
export const HtmlRenderView = defineAsyncComponent(
  () => import('@/components/mcp/HtmlRenderView.vue')
)

export function parseToolParams(raw: string): Record<string, unknown> | null {
  if (!raw.trim()) return null
  try {
    const value: unknown = JSON.parse(raw)
    return value && typeof value === 'object' && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : null
  } catch {
    return null
  }
}

export function coerceNumericParam(value: unknown): number | null {
  if (typeof value === 'number' && Number.isFinite(value)) return value
  if (typeof value === 'string' && value.trim()) {
    const parsed = Number(value)
    return Number.isFinite(parsed) ? parsed : null
  }
  return null
}

export function htmlRenderSummary(raw: string, loading: boolean): string {
  const match = /"(?:title|sectionId)"\s*:\s*("(?:[^"\\]|\\.)*")/.exec(raw)
  let label = ''
  try {
    label = match ? (JSON.parse(match[1]) as string) : ''
  } catch {
    label = ''
  }
  if (!loading) return label
  const size = `${(raw.length / 1024).toFixed(1)} KB`
  return label ? `${label} · ${size}` : size
}

export const matchesToolContractName = (toolName: string, expectedName: string): boolean =>
  toolName === expectedName || toolName.endsWith(`_${expectedName}`)

function isTerminalToolName(name: string): boolean {
  return (
    name.includes('terminal') ||
    name.includes('command') ||
    name.includes('exec') ||
    name.includes('skill_run')
  )
}

function toolIcon(name: string, terminal: boolean, processTool: boolean): string {
  if (matchesToolContractName(name, LEGACY_UPDATE_PLAN_TOOL_NAME)) return 'lucide:list-todo'
  if (
    /(^|_)browser_/.test(name) ||
    matchesToolContractName(name, 'load_url') ||
    matchesToolContractName(name, 'cdp_send')
  )
    return 'lucide:compass'
  if (terminal || processTool) return 'lucide:terminal'
  if (matchesToolContractName(name, 'read')) return 'lucide:book-open'
  if (matchesToolContractName(name, 'write') || matchesToolContractName(name, 'edit_text'))
    return 'lucide:pencil'
  if (matchesToolContractName(name, 'search')) return 'lucide:search'
  return 'lucide:wrench'
}

type ToolDescription = {
  name: string
  terminal: boolean
  icon: string
  autoExpand: 'always' | 'background' | 'never'
}

const descriptions = new Map<string, ToolDescription>()
export function describeTool(rawName: string): ToolDescription {
  const cached = descriptions.get(rawName)
  if (cached) return cached
  const name = rawName.trim().toLowerCase()
  const terminal = isTerminalToolName(name)
  const processTool = matchesToolContractName(name, 'process')
  const description: ToolDescription = {
    name,
    terminal,
    icon: toolIcon(name, terminal, processTool),
    autoExpand:
      name === 'subagent_orchestrator' || processTool
        ? 'always'
        : matchesToolContractName(name, 'exec') || matchesToolContractName(name, 'skill_run')
          ? 'background'
          : 'never'
  }
  if (descriptions.size >= 64) descriptions.clear()
  descriptions.set(rawName, description)
  return description
}

type SubagentProgressTask = {
  normalizedId: string
  taskId: string
  title: string
  label: string
  slotId: string
  sessionId?: string | null
  targetAgentId?: string | null
  targetAgentName: string
  status: string
  previewMarkdown?: string
  updatedAt?: number
  resultSummary?: string
}

type RawSubagentProgressTask = Partial<SubagentProgressTask> & {
  displayName?: string
}

type SubagentProgressPayload = {
  runId: string
  mode: 'parallel' | 'chain'
  tasks: RawSubagentProgressTask[]
}

export const parseSubagentProgress = (value: unknown): SubagentProgressPayload | null => {
  if (typeof value !== 'string' || !value.trim()) {
    return null
  }

  try {
    const parsed = JSON.parse(value) as SubagentProgressPayload
    return Array.isArray(parsed?.tasks) ? parsed : null
  } catch {
    return null
  }
}

export const normalizeOptionalText = (value: unknown): string =>
  typeof value === 'string' ? value.trim() : ''

export function subagentModeLabel(mode: string, t: (key: string) => string) {
  if (mode === 'parallel') return t('chat.toolCall.subagents.mode.parallel')
  if (mode === 'chain') return t('chat.toolCall.subagents.mode.chain')
  return mode
}

export const getSubagentStatusClass = (status: string): string => {
  if (status === 'error' || status === 'cancelled') {
    return 'text-destructive'
  }
  if (status.startsWith('waiting')) {
    return 'text-amber-700 dark:text-amber-400'
  }
  return 'text-muted-foreground'
}

export function normalizeSubagentTasks(
  progress: SubagentProgressPayload | null,
  t: (key: string) => string
): SubagentProgressTask[] {
  const unnamedAgentLabel = t('settings.deepchatAgents.unnamed')
  const unnamedTaskLabel = t('chat.toolCall.subagents.unnamedTask')

  return (progress?.tasks ?? []).map((task, index) => {
    const slotId = normalizeOptionalText(task.slotId)
    const displayName = normalizeOptionalText(task.displayName)
    const normalizedId =
      normalizeOptionalText(task.taskId) || slotId || `subagent-task-${index + 1}`
    const label = displayName || slotId || unnamedTaskLabel
    const title = normalizeOptionalText(task.title)

    return {
      ...task,
      normalizedId,
      taskId: normalizedId,
      title,
      label,
      slotId: slotId || normalizedId,
      sessionId: typeof task.sessionId === 'string' ? task.sessionId : (task.sessionId ?? null),
      targetAgentId:
        typeof task.targetAgentId === 'string' ? task.targetAgentId : (task.targetAgentId ?? null),
      targetAgentName:
        normalizeOptionalText(task.targetAgentName) || displayName || unnamedAgentLabel,
      status: normalizeOptionalText(task.status) || 'running'
    }
  })
}

export function getSubagentStatusLabel(status: string, t: (key: string) => string): string {
  switch (status) {
    case 'completed':
      return t('chat.toolCall.subagents.status.completed')
    case 'error':
      return t('chat.toolCall.subagents.status.error')
    case 'cancelled':
      return t('chat.toolCall.subagents.status.cancelled')
    case 'waiting_permission':
      return t('chat.toolCall.subagents.status.waiting_permission')
    case 'waiting_question':
      return t('chat.toolCall.subagents.status.waiting_question')
    case 'running':
      return t('chat.toolCall.subagents.status.running')
    case 'queued':
      return t('chat.toolCall.subagents.status.queued')
    default:
      return status
  }
}

export function parseToolDiff(block: DisplayAssistantMessageBlock) {
  if (block.status !== 'success') return null
  const name = (block.tool_call?.name ?? '').replace(/[_-]/g, '').toLowerCase()
  if ((name !== 'edittext' && name !== 'textreplace') || !block.tool_call?.response?.trim())
    return null
  try {
    const parsed = JSON.parse(block.tool_call.response) as {
      success?: boolean
      originalCode?: unknown
      updatedCode?: unknown
      replacements?: unknown
    }
    if (
      parsed.success === true &&
      typeof parsed.originalCode === 'string' &&
      typeof parsed.updatedCode === 'string'
    ) {
      return {
        originalCode: parsed.originalCode,
        updatedCode: parsed.updatedCode,
        replacements: typeof parsed.replacements === 'number' ? parsed.replacements : undefined
      }
    }
  } catch (error) {
    console.warn('[MessageBlockToolCall] Failed to parse diff response:', error)
  }
  return null
}

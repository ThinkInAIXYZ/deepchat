import type { ToolExecutionContract } from '@shared/types/core/mcp'
import {
  CRON_JOB_AGENT_TOOL_NAME,
  LIVE_DELEGATION_AGENT_TOOL_NAME,
  SKILL_VIEW_AGENT_TOOL_NAME
} from '@shared/agentTools'
import { GLOB_TOOL_NAME, GREP_TOOL_NAME } from '@shared/agentTools'

export type AgentToolReviewScope = 'command' | 'paths' | 'tool'

export interface AgentToolReviewDecision {
  readonly reviewed: boolean
  readonly scope: AgentToolReviewScope
  readonly permissionType: 'read' | 'write' | 'command'
}

const AGENT_FILESYSTEM_SERVER_NAME = 'agent-filesystem'

const NOT_REVIEWED: AgentToolReviewDecision = Object.freeze({
  reviewed: false,
  scope: 'tool',
  permissionType: 'read'
})

const TOOLS_WITH_OWN_APPROVAL_PATH: ReadonlySet<string> = new Set([
  CRON_JOB_AGENT_TOOL_NAME,
  'deepchat_question'
])

const NOT_REVIEWED_OPERATIONS: Readonly<Record<string, ReadonlySet<string>>> = Object.freeze({
  process: new Set(['list', 'poll', 'log']),
  ['str_replace_editor']: new Set(['view']),
  [LIVE_DELEGATION_AGENT_TOOL_NAME]: new Set([
    'list',
    'inspect',
    'read_result',
    'wait',
    'spawn',
    'follow_up'
  ])
})

const READ_ONLY_DESPITE_CONTRACT: ReadonlySet<string> = new Set([
  'memory_recall',
  SKILL_VIEW_AGENT_TOOL_NAME
])

const PATH_BEARING_AGENT_TOOLS: ReadonlySet<string> = new Set([
  'read',
  'write',
  'edit',
  GLOB_TOOL_NAME,
  GREP_TOOL_NAME,
  'exec',
  'apply_patch',
  'str_replace_editor'
])

function resolveOperation(args: Record<string, unknown>): string {
  for (const key of ['action', 'operation', 'command', 'method']) {
    const value = args[key]
    if (typeof value === 'string' && value.trim()) {
      return value.trim()
    }
  }
  return ''
}

export function isAgentToolPathBearing(toolName: string): boolean {
  return PATH_BEARING_AGENT_TOOLS.has(toolName)
}

export function requiresAgentToolApprovalShellProfile(serverName: string | undefined): boolean {
  return serverName === AGENT_FILESYSTEM_SERVER_NAME
}

export function resolveAgentToolReview(input: {
  toolName: string
  args: Record<string, unknown>
  execution?: ToolExecutionContract | null
  source?: 'mcp' | 'agent'
}): AgentToolReviewDecision {
  const { toolName, args, execution, source } = input

  if (source !== 'agent') {
    return NOT_REVIEWED
  }

  if (TOOLS_WITH_OWN_APPROVAL_PATH.has(toolName) || READ_ONLY_DESPITE_CONTRACT.has(toolName)) {
    return NOT_REVIEWED
  }

  const operation = resolveOperation(args)
  if (operation && NOT_REVIEWED_OPERATIONS[toolName]?.has(operation)) {
    return NOT_REVIEWED
  }

  if (toolName === 'exec') {
    const command = args.command
    return typeof command === 'string' && command.trim()
      ? { reviewed: true, scope: 'command', permissionType: 'command' }
      : NOT_REVIEWED
  }

  if (execution?.effect !== 'write') {
    return NOT_REVIEWED
  }

  return {
    reviewed: true,
    scope: isAgentToolPathBearing(toolName) ? 'paths' : 'tool',
    permissionType: 'write'
  }
}

import type {
  ProgrammaticToolInvocationName,
  ProgrammaticToolPropertyName
} from '../programmaticTools'
import type { MCPToolDefinition } from '@shared/types/mcp'
import { defineRouteContract, type } from '../common'
import type { JsonValue } from '../json'

export {
  PROGRAMMATIC_TOOL_NAME_MAX_CHARACTERS,
  type ProgrammaticToolInvocationName,
  type ProgrammaticToolPropertyName
} from '../programmaticTools'

export const PROGRAMMATIC_TOOL_SEARCH_MAX_RESULTS = 32

export const PROGRAMMATIC_TOOL_BATCH_MAX_STEPS = 64

export const PROGRAMMATIC_TOOL_RPC_ENVELOPE_OVERHEAD_BYTES = 64 * 1024

export const PROGRAMMATIC_TOOL_RPC_MAX_BODY_BYTES =
  4 * 1024 * 1024 + PROGRAMMATIC_TOOL_RPC_ENVELOPE_OVERHEAD_BYTES

export const PROGRAMMATIC_TOOL_RPC_TIMEOUT_MS = 30 * 60_000

export const PROGRAMMATIC_TOOL_QUERY_MAX_CHARACTERS = 4_096

export const PROGRAMMATIC_TOOL_DESCRIPTION_MAX_CHARACTERS = 2_048

export const PROGRAMMATIC_TOOL_SIGNATURE_MAX_CHARACTERS = 16 * 1024

export const PROGRAMMATIC_TOOL_EXAMPLE_MAX_CHARACTERS = 32 * 1024

const PROGRAMMATIC_TOOL_FROM_PATTERN = /^\$steps\/(0|[1-9][0-9]*)\/result(.*)$/s

export function decodeProgrammaticToolJsonPointer(value: string): string[] {
  return value
    .slice(1)
    .split('/')
    .map((segment) => segment.replaceAll('~1', '/').replaceAll('~0', '~'))
}

export function parseProgrammaticToolBindingSource(
  value: string
): Readonly<{ stepIndex: number; resultPointer: string }> | null {
  const match = PROGRAMMATIC_TOOL_FROM_PATTERN.exec(value)
  if (!match) return null
  const stepIndex = Number(match[1])
  if (!Number.isSafeInteger(stepIndex)) return null
  return Object.freeze({ stepIndex, resultPointer: match[2] })
}

type ProgrammaticToolJsonObject = Record<ProgrammaticToolPropertyName, JsonValue>

type ProgrammaticToolSummary = {
  name: ProgrammaticToolInvocationName
  source: 'mcp' | 'plugin'
  effect: 'read' | 'write'
  description: string
  inputSignature: string
  callExample: string
}

type ProgrammaticToolError = {
  code: string
  message: string
  retriable: boolean
}

export type ProgrammaticToolStepResult =
  | {
      childOrdinal: number
      status: 'success'
      result: JsonValue
    }
  | {
      childOrdinal: number
      status: 'error'
      error: ProgrammaticToolError
    }
  | { childOrdinal: number; status: 'not_started' }

type ProgrammaticToolBinding = { to: string; from: string }

type ProgrammaticToolBatchStep = {
  target: ProgrammaticToolInvocationName
  arguments: ProgrammaticToolJsonObject
  bindings?: ProgrammaticToolBinding[]
}

export const toolsListDefinitionsRoute = defineRouteContract({
  name: 'tools.listDefinitions',
  acceptsEmptyInput: true,
  input: type<{
    enabledMcpTools?: string[]
    disabledAgentTools?: string[]
    chatMode?: 'agent' | 'acp agent'
    supportsVision?: boolean
    agentWorkspacePath?: string | null
    conversationId?: string
    toolMode?: 'agent' | 'code' | 'minimal'
    agentId?: string
    providerId?: string
    modelId?: string
  }>(),
  output: type<{ tools: MCPToolDefinition[] }>()
})

export const toolSearchRoute = defineRouteContract({
  name: 'tool.search',
  input: type<{ query: string; limit?: number }>(),
  output: type<{ tools: ProgrammaticToolSummary[]; truncated: boolean }>()
})

export const toolDescribeRoute = defineRouteContract({
  name: 'tool.describe',
  input: type<{ target: ProgrammaticToolInvocationName }>(),
  output: type<{
    tool: ProgrammaticToolSummary & { inputSchema: ProgrammaticToolJsonObject }
  }>()
})

export const toolCallRoute = defineRouteContract({
  name: 'tool.call',
  input: type<{ target: ProgrammaticToolInvocationName; arguments: ProgrammaticToolJsonObject }>(),
  output: type<{ step: ProgrammaticToolStepResult }>()
})

export const toolBatchRoute = defineRouteContract({
  name: 'tool.batch',
  input: type<{ steps: ProgrammaticToolBatchStep[] }>(),
  output: type<{ steps: ProgrammaticToolStepResult[] }>()
})

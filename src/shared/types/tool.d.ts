import type {
  MCPToolDefinition,
  MCPToolCall,
  MCPToolResponse,
  NestedToolDispatchCommit,
  NestedToolOutcomeCommit,
  ToolDispatchCommit,
  ToolOutcomeProjectionRegistrar
} from '../core/mcp'
import type { DeepChatSubagentCapability, PermissionMode, SessionKind } from '../agent-interface'
import type { DeepChatExecutionContract } from './execution-contract'
import type { CommandShellProfile, ResolvedCommandShell } from '../commandShell'

export type AgentToolProgressUpdate = {
  kind: 'subagent_orchestrator'
  toolCallId: string
  responseMarkdown: string
  progressJson: string
}

export interface ToolDefinitionContext {
  enabledMcpTools?: string[]
  enabledMcpServerIds?: string[]
  requireCompleteCatalog?: boolean
  agentId?: string
  disabledAgentTools?: string[]
  chatMode?: 'agent' | 'acp agent'
  supportsVision?: boolean
  agentWorkspacePath?: string | null
  conversationId?: string
  sessionKind?: SessionKind
  activeSkillNames?: string[]
  subagentCapability?: DeepChatSubagentCapability
}

export interface ToolCallOptions {
  runId?: string
  messageId?: string
  requestSeq?: number
  manifestHash?: string
  tapeIncarnationId?: string
  executionContract?: DeepChatExecutionContract
  onProgress?: (update: AgentToolProgressUpdate) => void
  signal?: AbortSignal
  permissionMode?: PermissionMode
  activeSkillNames?: string[]
  agentId?: string
  enabledMcpServerIds?: string[]
  commitDispatch?: ToolDispatchCommit
  commitNestedDispatch?: NestedToolDispatchCommit
  commitNestedToolOutcome?: NestedToolOutcomeCommit
  registerOutcomeProjection?: ToolOutcomeProjectionRegistrar
  commandShell?: ResolvedCommandShell
  oneShotCommandGrantId?: string
  permissionLease?: ToolPermissionLeaseCapability
}

export type ToolPermissionLeaseCapability = Readonly<{
  kind: 'file' | 'settings'
  leaseId: string
}>

export interface ToolPermissionPreCheckResult {
  needsPermission: true
  toolName: string
  serverName: string
  permissionType: 'read' | 'write' | 'all' | 'command'
  description: string
  paths?: string[]
  command?: string
  commandSignature?: string
  shellProfile?: CommandShellProfile
  commandInfo?: {
    command: string
    riskLevel: 'low' | 'medium' | 'high' | 'critical'
    suggestion: string
    signature?: string
    baseCommand?: string
  }
  providerId?: string
  requestId?: string
  sessionId?: string
  agentId?: string
  agentName?: string
  conversationId?: string
  rememberable?: boolean
  requiresUserConfirmation?: boolean
  [key: string]: unknown
}

export interface ToolDefinitionUniverseSnapshot {
  readonly definitions: readonly MCPToolDefinition[]
  readonly complete: boolean
  readonly unavailableSourceCount: number
}

export interface ToolServicePort {
  getAllToolDefinitions(context: ToolDefinitionContext): Promise<MCPToolDefinition[]>

  getToolDefinitionUniverse(
    context: ToolDefinitionContext,
    options?: { readonly signal?: AbortSignal }
  ): Promise<ToolDefinitionUniverseSnapshot>

  getConfigurableAgentToolDefinitions(context: ToolDefinitionContext): Promise<MCPToolDefinition[]>

  syncAgentToolContext(context: {
    chatMode?: 'agent' | 'acp agent'
    agentWorkspacePath?: string | null
  }): void

  callTool(
    request: MCPToolCall,
    options?: ToolCallOptions
  ): Promise<{ content: unknown; rawData: MCPToolResponse }>

  preCheckToolPermission(
    request: MCPToolCall,
    options?: {
      permissionMode?: PermissionMode
      signal?: AbortSignal
      activeSkillNames?: string[]
      commandShell?: ResolvedCommandShell
    }
  ): Promise<ToolPermissionPreCheckResult | null>

  clearConversationToolMapping(conversationId: string): void

  buildToolSystemPrompt(context: {
    conversationId?: string
    toolDefinitions?: MCPToolDefinition[]
  }): string
}

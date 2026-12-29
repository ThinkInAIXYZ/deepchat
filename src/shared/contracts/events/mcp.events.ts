import type {
  MCPServerConfig,
  MCPContentItem,
  McpAppConsentRequestPayload,
  McpElicitationDecision,
  McpElicitationRequestPayload,
  McpEnterpriseIdentityStatus,
  McpSamplingDecision,
  McpSamplingRequestPayload,
  McpServerAuthStatus
} from '@shared/types/mcp'
import { defineEventContract, type } from '../common'

type McpServerLifecycleStatusContract =
  | 'connecting'
  | 'connected'
  | 'timeout'
  | 'retrying'
  | 'failed'
  | 'stopped'

type McpServerStatusPhaseContract = 'startup' | 'manual' | 'retry' | 'shutdown'

type McpServerStatusReasonContract = 'soft-timeout' | 'hard-timeout' | 'connect-error' | 'shutdown'

export const mcpServerStartedEvent = defineEventContract({
  name: 'mcp.server.started',
  payload: type<{ serverName: string; version: number }>()
})

export const mcpServerStoppedEvent = defineEventContract({
  name: 'mcp.server.stopped',
  payload: type<{ serverName: string; version: number }>()
})

export const mcpConfigChangedEvent = defineEventContract({
  name: 'mcp.config.changed',
  payload: type<{
    mcpServers: Record<string, MCPServerConfig>
    mcpEnabled: boolean
    version: number
  }>()
})

export const mcpServerStatusChangedEvent = defineEventContract({
  name: 'mcp.server.status.changed',
  payload: type<{
    serverName: string
    name?: string
    lifecycleStatus: McpServerLifecycleStatusContract
    status?: McpServerLifecycleStatusContract | 'running'
    isRunning: boolean
    phase?: McpServerStatusPhaseContract
    attempt?: number
    reason?: McpServerStatusReasonContract
    message?: string
    version: number
  }>()
})

export const mcpServerAuthChangedEvent = defineEventContract({
  name: 'mcp.server.auth.changed',
  payload: type<{
    serverName: string
    status: McpServerAuthStatus
    version: number
  }>()
})

export const mcpEnterpriseAuthChangedEvent = defineEventContract({
  name: 'mcp.enterprise.auth.changed',
  payload: type<{ status: McpEnterpriseIdentityStatus; version: number }>()
})

export const mcpToolCallResultEvent = defineEventContract({
  name: 'mcp.toolCall.result',
  payload: type<{
    functionName?: string
    content: string | MCPContentItem[]
    version: number
  }>()
})

export const mcpSamplingRequestEvent = defineEventContract({
  name: 'mcp.sampling.request',
  payload: type<{ request: McpSamplingRequestPayload; version: number }>()
})

export const mcpSamplingDecisionEvent = defineEventContract({
  name: 'mcp.sampling.decision',
  payload: type<{ decision: McpSamplingDecision; version: number }>()
})

export const mcpSamplingCancelledEvent = defineEventContract({
  name: 'mcp.sampling.cancelled',
  payload: type<{
    requestId: string
    reason?: string
    version: number
  }>()
})

export const mcpElicitationRequestEvent = defineEventContract({
  name: 'mcp.elicitation.request',
  payload: type<{ request: McpElicitationRequestPayload; version: number }>()
})

export const mcpElicitationDecisionEvent = defineEventContract({
  name: 'mcp.elicitation.decision',
  payload: type<{ decision: McpElicitationDecision; version: number }>()
})

export const mcpElicitationCancelledEvent = defineEventContract({
  name: 'mcp.elicitation.cancelled',
  payload: type<{
    requestId: string
    reason?: string
    version: number
  }>()
})

export const mcpAppConsentRequestEvent = defineEventContract({
  name: 'mcp.app.consent.request',
  payload: type<{ request: McpAppConsentRequestPayload; version: number }>()
})

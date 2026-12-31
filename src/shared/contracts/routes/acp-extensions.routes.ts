import { defineRouteContract, type } from '../common'
import type { AcpExtensionState } from '../../types/acp-extensions'

export type AcpElicitationValue = string | number | boolean | string[]

export type AcpElicitationDecision = {
  requestId: string
  action: 'accept' | 'decline' | 'cancel'
  content?: Record<string, AcpElicitationValue>
}

type Field = {
  name: string
  title: string
  description?: string
  type: 'string' | 'number' | 'integer' | 'boolean' | 'single-select' | 'multi-select'
  required: boolean
  secret?: boolean
  preview?: string
  customAnswerFor?: string
  noteFor?: string
  options?: Array<{
    value: string
    title: string
    description?: string
    preview?: string
  }>
  defaultValue?: unknown
  format?: 'date' | 'date-time' | 'email' | 'uri'
  minLength?: number
  maxLength?: number
  minimum?: number
  maximum?: number
  minItems?: number
  maxItems?: number
}

export type AcpElicitationView = {
  requestId: string
  agentId: string
  agentName: string
  conversationId?: string
  toolCallId?: string
  mode: 'form' | 'url'
  message: string
  fields: Field[]
  url?: string
  expiresAt?: number
  status: 'pending' | 'waiting_external' | 'completed'
}

export const acpElicitationListRoute = defineRouteContract({
  name: 'acp.elicitation.list',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ requests: AcpElicitationView[]; version: number }>()
})

export const acpElicitationRespondRoute = defineRouteContract({
  name: 'acp.elicitation.respond',
  input: type<AcpElicitationDecision>(),
  output: type<{ resolved: boolean }>()
})

type SessionInput = { sessionId: string }

export const acpExtensionsInspectRoute = defineRouteContract({
  name: 'acp.extensions.inspect',
  input: type<SessionInput & { agentId: string }>(),
  output: type<{ state: AcpExtensionState | null }>()
})

export const acpRateLimitsRefreshRoute = defineRouteContract({
  name: 'acp.rateLimits.refresh',
  input: type<SessionInput & { accountId?: string; modelId?: string }>(),
  output: type<{ refreshed: true }>()
})

export const acpTasksListRoute = defineRouteContract({
  name: 'acp.tasks.list',
  input: type<SessionInput>(),
  output: type<{ refreshed: true }>()
})

export const acpTaskControlRoute = defineRouteContract({
  name: 'acp.tasks.control',
  input: type<
    SessionInput & {
      taskId: string
      action: 'output' | 'cancel'
      tail?: number
    }
  >(),
  output: type<{ output: string }>()
})

export const acpHistoryReadRoute = defineRouteContract({
  name: 'acp.history.read',
  input: type<SessionInput>(),
  output: type<{ read: true }>()
})

export const acpHistoryImportRoute = defineRouteContract({
  name: 'acp.history.import',
  input: type<SessionInput>(),
  output: type<{ imported: true }>()
})

export const acpGoalControlRoute = defineRouteContract({
  name: 'acp.goal.control',
  input: type<
    SessionInput & { action: 'set' | 'resume' | 'pause' | 'clear'; objective?: string }
  >(),
  output: type<{ started: true }>()
})

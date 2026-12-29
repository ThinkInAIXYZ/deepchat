import { defineRouteContract, type } from '../common'

const MAX_RENDERER_PERFORMANCE_ELAPSED_MS = 24 * 60 * 60 * 1000

const MAX_RENDERER_PERFORMANCE_RUN_ID_LENGTH = 160

export type RendererPerformanceScope = 'startup' | 'workload' | 'chat-session'

export type RendererPerformancePhase =
  | 'shell-mounted'
  | 'app-stores-ready'
  | 'bootstrap-ready'
  | 'bootstrap-fallback'
  | 'route-ready'
  | 'interactive'
  | 'deferred-settled'
  | 'selected'
  | 'preparation-started'
  | 'cache-committed'
  | 'messages-prepared'
  | 'messages-committed'
  | 'first-message-paint'
  | 'input-ready'
  | 'secondary-state-ready'

export type RendererPerformanceOutcome = 'completed' | 'failed' | 'cancelled'

export type RendererStartupWorkloadTaskId =
  | 'main.bootstrap'
  | 'main.session.firstPage'
  | 'main.provider.warmup'

export type RendererStartupWorkloadTaskState = 'completed' | 'failed' | 'cancelled'

export type RendererPerformanceRecord = {
  schemaVersion: 1
  source: 'chat-main'
  scope: RendererPerformanceScope
  phase: RendererPerformancePhase
  outcome: RendererPerformanceOutcome
  elapsedMs: number
  startupRunId?: string
  fallback?: boolean
  sessionEpoch?: number
  workloadTaskId?: RendererStartupWorkloadTaskId
  workloadTaskState?: RendererStartupWorkloadTaskState
}

export type RendererPerformanceRecordInput = {
  schemaVersion: 1
  source: 'chat-main'
  scope: RendererPerformanceScope
  phase: RendererPerformancePhase
  outcome?: RendererPerformanceOutcome
  elapsedMs: number
  startupRunId?: string
  fallback?: boolean
  sessionEpoch?: number
  workloadTaskId?: RendererStartupWorkloadTaskId
  workloadTaskState?: RendererStartupWorkloadTaskState
}

export const performanceRecordRendererRoute = defineRouteContract({
  name: 'performance.recordRenderer',
  input: type<RendererPerformanceRecordInput>(),
  output: type<{ accepted: boolean }>()
})

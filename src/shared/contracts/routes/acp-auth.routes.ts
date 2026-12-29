import { defineRouteContract, type } from '../common'

type AcpAuthMethod = {
  id: string
  name: string
  description?: string
  type: 'agent' | 'terminal' | 'unsupported'
}

export type AcpAuthChallenge = {
  id: string
  agentId: string
  agentName: string
  workdir: string
  methods: AcpAuthMethod[]
  origin: 'draft_session' | 'session_prepare' | 'settings_probe'
  sessionId?: string
}

export type AcpAuthRunState =
  | 'required'
  | 'running'
  | 'reconnecting'
  | 'succeeded'
  | 'cancelled'
  | 'failed'

export type AcpAuthRunStatus = {
  challengeId: string
  runId?: string
  state: AcpAuthRunState
  error?: string
  version: number
}

export const acpAuthInspectRoute = defineRouteContract({
  name: 'acpAuth.inspect',
  input: type<{ agentId: string; workdir?: string }>(),
  output: type<{ challenge: AcpAuthChallenge }>()
})

export const acpAuthStartRoute = defineRouteContract({
  name: 'acpAuth.start',
  input: type<{ challengeId: string; methodId: string }>(),
  output: type<AcpAuthRunStatus>()
})

export const acpAuthInputRoute = defineRouteContract({
  name: 'acpAuth.input',
  input: type<{ runId: string; data: string }>(),
  output: type<{ sent: true }>()
})

export const acpAuthCancelRoute = defineRouteContract({
  name: 'acpAuth.cancel',
  input: type<{ runId: string }>(),
  output: type<{ cancelled: boolean }>()
})

export const acpAuthStatusRoute = defineRouteContract({
  name: 'acpAuth.status',
  input: type<{ challengeId: string }>(),
  output: type<AcpAuthRunStatus>()
})

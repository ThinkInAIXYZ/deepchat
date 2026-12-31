import { type TimestampMs, defineEventContract, type } from '../common'
import type {
  ToolchainDownloadReason,
  ToolchainInstallPhase,
  ToolchainKind,
  ToolchainResolveReason
} from '../routes/toolchains.routes'

export const toolchainsProgressEvent = defineEventContract({
  name: 'toolchains.progress',
  payload: type<{
    kind: ToolchainKind
    phase: ToolchainInstallPhase
    receivedBytes: number
    totalBytes: number | null
    error: ToolchainDownloadReason | null
    version: TimestampMs
  }>()
})

export const toolchainsMissingEvent = defineEventContract({
  name: 'toolchains.missing',
  payload: type<{
    missing: Array<{ kind: ToolchainKind; reason: ToolchainResolveReason }>
    version: TimestampMs
  }>()
})

export const toolchainsChangedEvent = defineEventContract({
  name: 'toolchains.changed',
  payload: type<{ version: TimestampMs }>()
})

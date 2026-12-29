import { defineRouteContract, type } from '../common'
import {
  TOOLCHAIN_DOWNLOAD_REASONS,
  TOOLCHAIN_INSTALL_PHASES,
  TOOLCHAIN_KINDS,
  TOOLCHAIN_RESOLVE_REASONS,
  TOOLCHAIN_SOURCES
} from '../../types/toolchains'

export type ToolchainKind = (typeof TOOLCHAIN_KINDS)[number]

export type ToolchainSource = (typeof TOOLCHAIN_SOURCES)[number]

export type ToolchainResolveReason = (typeof TOOLCHAIN_RESOLVE_REASONS)[number]

export type ToolchainDownloadReason = (typeof TOOLCHAIN_DOWNLOAD_REASONS)[number]

export type ToolchainInstallPhase = (typeof TOOLCHAIN_INSTALL_PHASES)[number]

type ToolchainSelection = {
  source: ToolchainSource
  version?: string
  customPath?: string
}

type ToolchainInstallProgress = {
  kind: ToolchainKind
  phase: ToolchainInstallPhase
  receivedBytes: number
  totalBytes: number | null
  error: ToolchainDownloadReason | null
}

type ToolchainKindStatus = {
  kind: ToolchainKind
  selection: ToolchainSelection
  derived: boolean
  availability: 'ready' | 'missing' | 'incomplete' | 'unconfigured'
  reason: ToolchainResolveReason | null
  resolvedVersion: string | null
  resolvedPath: string | null
  bundledAvailable: boolean
  managedAvailable: boolean
  system: { path: string; version: string | null } | null
  install: ToolchainInstallProgress | null
  ocrCompatible: boolean | null
}

type ToolchainMissingNotice = { kind: ToolchainKind; reason: ToolchainResolveReason }

export type ToolchainStatusSnapshot = {
  node: ToolchainKindStatus
  uv: ToolchainKindStatus
  cloudflared: ToolchainKindStatus
  missing: ToolchainMissingNotice[]
}

type ToolchainState = {
  schemaVersion: 1
  node: ToolchainSelection
  uv: ToolchainSelection
  cloudflared: ToolchainSelection
}

type ToolchainMutationResult =
  | { status: 'ok'; state: ToolchainState }
  | {
      status: 'cancelled'
      reason: 'cancelled'
      state: ToolchainState
    }

export const toolchainsGetStatusRoute = defineRouteContract({
  name: 'toolchains.getStatus',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<ToolchainStatusSnapshot>()
})

export const toolchainsSetSourceRoute = defineRouteContract({
  name: 'toolchains.setSource',
  input: type<{ kind: ToolchainKind; selection: ToolchainSelection }>(),
  output: type<ToolchainState>()
})

export const toolchainsInstallRoute = defineRouteContract({
  name: 'toolchains.install',
  input: type<{ kind: ToolchainKind }>(),
  output: type<ToolchainMutationResult>()
})

export const toolchainsCancelInstallRoute = defineRouteContract({
  name: 'toolchains.cancelInstall',
  input: type<{ kind: ToolchainKind }>(),
  output: type<{ cancelled: boolean }>()
})

export const toolchainsRepairRoute = defineRouteContract({
  name: 'toolchains.repair',
  input: type<{ kind: ToolchainKind }>(),
  output: type<ToolchainMutationResult>()
})

export const toolchainsRevertRoute = defineRouteContract({
  name: 'toolchains.revert',
  input: type<{ kind: ToolchainKind }>(),
  output: type<ToolchainState>()
})

export const toolchainsPickCustomRoute = defineRouteContract({
  name: 'toolchains.pickCustom',
  input: type<{ kind: ToolchainKind }>(),
  output: type<{ canceled: boolean; state: ToolchainState }>()
})

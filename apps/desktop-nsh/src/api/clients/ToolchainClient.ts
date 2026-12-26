import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/toolchains.events'
import * as routes from '@shared/contracts/routes/toolchains.routes'
import type { DeepchatEventPayload } from '@shared/contracts/events'

import type { ToolchainKind, ToolchainSelection } from '@shared/types/toolchains'
import { getDeepchatBridge } from './core'

export function createToolchainClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getStatus() {
    return await bridge.invoke(routes.toolchainsGetStatusRoute.name, {})
  }

  async function setSource(kind: ToolchainKind, selection: ToolchainSelection) {
    return await bridge.invoke(routes.toolchainsSetSourceRoute.name, { kind, selection })
  }

  async function install(kind: ToolchainKind) {
    return await bridge.invoke(routes.toolchainsInstallRoute.name, { kind })
  }

  async function cancelInstall(kind: ToolchainKind) {
    return await bridge.invoke(routes.toolchainsCancelInstallRoute.name, { kind })
  }

  async function repair(kind: ToolchainKind) {
    return await bridge.invoke(routes.toolchainsRepairRoute.name, { kind })
  }

  async function revert(kind: ToolchainKind) {
    return await bridge.invoke(routes.toolchainsRevertRoute.name, { kind })
  }

  async function pickCustom(kind: ToolchainKind) {
    return await bridge.invoke(routes.toolchainsPickCustomRoute.name, { kind })
  }

  function onProgress(listener: (payload: DeepchatEventPayload<'toolchains.progress'>) => void) {
    return bridge.on(events.toolchainsProgressEvent.name, listener)
  }

  function onMissing(listener: (payload: DeepchatEventPayload<'toolchains.missing'>) => void) {
    return bridge.on(events.toolchainsMissingEvent.name, listener)
  }

  function onChanged(listener: (payload: DeepchatEventPayload<'toolchains.changed'>) => void) {
    return bridge.on(events.toolchainsChangedEvent.name, listener)
  }

  return {
    getStatus,
    setSource,
    install,
    cancelInstall,
    repair,
    revert,
    pickCustom,
    onProgress,
    onMissing,
    onChanged
  }
}

export type ToolchainClient = ReturnType<typeof createToolchainClient>

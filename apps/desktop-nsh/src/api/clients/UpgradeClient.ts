import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/upgrade.events'
import * as routes from '@shared/contracts/routes/upgrade.routes'

import { getDeepchatBridge } from './core'

export function createUpgradeClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getUpdateStatus() {
    const result = await bridge.invoke(routes.upgradeGetStatusRoute.name, {})
    return result.snapshot
  }

  async function checkUpdate(type?: string) {
    await bridge.invoke(routes.upgradeCheckRoute.name, { type })
  }

  async function goDownloadUpgrade(type: 'github' | 'official') {
    await bridge.invoke(routes.upgradeOpenDownloadRoute.name, { type })
  }

  async function startDownloadUpdate() {
    const result = await bridge.invoke(routes.upgradeStartDownloadRoute.name, {})
    return result.started
  }

  async function mockDownloadedUpdate() {
    const result = await bridge.invoke(routes.upgradeMockDownloadedRoute.name, {})
    return result.updated
  }

  async function clearMockUpdate() {
    const result = await bridge.invoke(routes.upgradeClearMockRoute.name, {})
    return result.updated
  }

  async function restartToUpdate() {
    const result = await bridge.invoke(routes.upgradeRestartToUpdateRoute.name, {})
    return result.restarted
  }

  function onStatusChanged(
    listener: (payload: {
      status:
        | 'checking'
        | 'available'
        | 'not-available'
        | 'downloading'
        | 'downloaded'
        | 'error'
        | null
      error?: string | null
      info?: {
        version: string
        releaseDate: string
        releaseNotes: string
        githubUrl?: string
        downloadUrl?: string
        isMock?: boolean
      } | null
      type?: string
      version: number
    }) => void
  ) {
    return bridge.on(events.upgradeStatusChangedEvent.name, listener)
  }

  function onProgress(
    listener: (payload: {
      bytesPerSecond: number
      percent: number
      transferred: number
      total: number
      version: number
    }) => void
  ) {
    return bridge.on(events.upgradeProgressEvent.name, listener)
  }

  function onWillRestart(listener: (payload: { version: number }) => void) {
    return bridge.on(events.upgradeWillRestartEvent.name, listener)
  }

  function onError(listener: (payload: { error: string; version: number }) => void) {
    return bridge.on(events.upgradeErrorEvent.name, listener)
  }

  return {
    getUpdateStatus,
    checkUpdate,
    goDownloadUpgrade,
    startDownloadUpdate,
    mockDownloadedUpdate,
    clearMockUpdate,
    restartToUpdate,
    onStatusChanged,
    onProgress,
    onWillRestart,
    onError
  }
}

export type UpgradeClient = ReturnType<typeof createUpgradeClient>

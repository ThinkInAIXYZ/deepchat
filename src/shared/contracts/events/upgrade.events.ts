import { defineEventContract, type } from '../common'

type UpgradeInfo = {
  version: string
  releaseDate: string
  releaseNotes: string
  githubUrl?: string
  downloadUrl?: string
  isMock?: boolean
} | null

export const upgradeStatusChangedEvent = defineEventContract({
  name: 'upgrade.status.changed',
  payload: type<{
    status:
      | 'checking'
      | 'available'
      | 'not-available'
      | 'downloading'
      | 'downloaded'
      | 'error'
      | null
    error?: string | null
    info?: UpgradeInfo
    type?: string
    version: number
  }>()
})

export const upgradeProgressEvent = defineEventContract({
  name: 'upgrade.progress',
  payload: type<{
    bytesPerSecond: number
    percent: number
    transferred: number
    total: number
    version: number
  }>()
})

export const upgradeWillRestartEvent = defineEventContract({
  name: 'upgrade.willRestart',
  payload: type<{ version: number }>()
})

export const upgradeErrorEvent = defineEventContract({
  name: 'upgrade.error',
  payload: type<{ error: string; version: number }>()
})

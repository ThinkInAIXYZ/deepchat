import { defineRouteContract, type } from '../common'

type UpdateInfo = {
  version: string
  releaseDate: string
  releaseNotes: string
  githubUrl?: string
  downloadUrl?: string
  isMock?: boolean
} | null

type UpdateProgress = {
  bytesPerSecond: number
  percent: number
  transferred: number
  total: number
} | null

export const upgradeGetStatusRoute = defineRouteContract({
  name: 'upgrade.getStatus',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{
    snapshot: {
      status:
        | 'checking'
        | 'available'
        | 'not-available'
        | 'downloading'
        | 'downloaded'
        | 'error'
        | null
      progress: UpdateProgress
      error: string | null
      updateInfo: UpdateInfo
    }
  }>()
})

export const upgradeCheckRoute = defineRouteContract({
  name: 'upgrade.check',
  acceptsEmptyInput: true,
  input: type<{ type?: string }>(),
  output: type<{ checked: true }>()
})

export const upgradeOpenDownloadRoute = defineRouteContract({
  name: 'upgrade.openDownload',
  input: type<{ type: 'github' | 'official' }>(),
  output: type<{ opened: true }>()
})

export const upgradeStartDownloadRoute = defineRouteContract({
  name: 'upgrade.startDownload',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ started: boolean }>()
})

export const upgradeMockDownloadedRoute = defineRouteContract({
  name: 'upgrade.mockDownloaded',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ updated: boolean }>()
})

export const upgradeClearMockRoute = defineRouteContract({
  name: 'upgrade.clearMock',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ updated: boolean }>()
})

export const upgradeRestartToUpdateRoute = defineRouteContract({
  name: 'upgrade.restartToUpdate',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ restarted: boolean }>()
})

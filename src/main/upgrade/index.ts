import logger from '@shared/logger'
import type { DeepchatEventPublisher } from '@shared/contracts/events'
import type { UpdaterBackendPort } from '@/host/ports'
import { getHostPorts } from '@/host/runtime'
import { compare } from 'compare-versions'
import fs from 'fs'
import path from 'path'
import type { UpdateSettings } from './settings'

interface UpdateInfo {
  version: string
  releaseDate?: string | Date
  releaseNotes?: string | ReleaseNoteItem[] | null
}

const GITHUB_OWNER = 'ThinkInAIXYZ'
const GITHUB_REPO = 'deepchat'
const OFFICIAL_DOWNLOAD_URL = 'https://deepchatai.cn/#/download'
const UPDATE_CHANNEL_STABLE = 'stable'
const UPDATE_CHANNEL_BETA = 'beta'
const PRERELEASE_VERSION_REGEX = /-(?:alpha|beta|rc|canary)(?:[.-]\d+)?$/i

const isPrereleaseVersion = (version: string): boolean => {
  return PRERELEASE_VERSION_REGEX.test(version)
}

type ReleaseNoteItem = {
  version?: string | null
  note?: string | null
}

interface VersionInfo {
  version: string
  releaseDate: string
  releaseNotes: string
  githubUrl: string
  downloadUrl: string
  isMock?: boolean
}

type UpdateStatus =
  | 'checking'
  | 'available'
  | 'not-available'
  | 'downloading'
  | 'downloaded'
  | 'error'

export type UpgradeFailureObservation = {
  operation:
    | 'check'
    | 'download'
    | 'install'
    | 'install_verification'
    | 'marker_reconcile'
    | 'marker_write'
    | 'runtime'
  errorCategory: 'persistence' | 'provider' | 'unknown'
}

interface UpdateProgress {
  bytesPerSecond: number
  percent: number
  transferred: number
  total: number
}

const normalizeUpdateChannel = (channel?: string): 'stable' | 'beta' => {
  return channel === UPDATE_CHANNEL_BETA ? UPDATE_CHANNEL_BETA : UPDATE_CHANNEL_STABLE
}

const formatTagVersion = (version: string): string => {
  return version.startsWith('v') ? version : `v${version}`
}

const buildReleaseUrl = (version: string): string => {
  return `https://github.com/${GITHUB_OWNER}/${GITHUB_REPO}/releases/tag/${formatTagVersion(version)}`
}

const formatReleaseNotes = (notes?: string | ReleaseNoteItem[] | null): string => {
  if (!notes) return ''
  if (typeof notes === 'string') return notes
  if (!Array.isArray(notes)) return String(notes)
  const blocks = notes
    .map((note) => {
      const title = note.version ? `## ${note.version}` : ''
      const body = note.note ?? ''
      return [title, body].filter(Boolean).join('\n')
    })
    .filter((entry) => entry.length > 0)
  return blocks.join('\n\n')
}

const toVersionInfo = (info: UpdateInfo): VersionInfo => {
  const rawReleaseDate = info.releaseDate as unknown
  const releaseDate =
    rawReleaseDate instanceof Date
      ? rawReleaseDate.toISOString()
      : typeof rawReleaseDate === 'string'
        ? rawReleaseDate
        : ''
  const releaseUrl = buildReleaseUrl(info.version)
  return {
    version: info.version,
    releaseDate,
    releaseNotes: formatReleaseNotes(info.releaseNotes),
    githubUrl: releaseUrl,
    downloadUrl: OFFICIAL_DOWNLOAD_URL
  }
}

const getUpdateMarkerFilePath = () => {
  return path.join(getHostPorts().paths.getPath('userData'), 'auto_update_marker.json')
}

export class UpgradeService {
  private _lock: boolean = false
  private _status: UpdateStatus = 'not-available'
  private _progress: UpdateProgress | null = null
  private _error: string | null = null
  private _versionInfo: VersionInfo | null = null
  private _lastCheckTime: number = 0
  private _lastCheckType?: string
  private _updateMarkerPath: string
  private _previousUpdateFailed: boolean = false
  private _isUpdating: boolean = false
  private _isMockUpdate: boolean = false
  private _automaticCheckFailureActive: boolean = false
  private _activeCheckOperations: number = 0
  private _downloadOperationActive: boolean = false
  private _checkFailureObserved: boolean = false
  private _downloadFailureObserved: boolean = false
  private _installFailureObserved: boolean = false
  private readonly requestUpdateInstall: (installAction: () => void) => Promise<void>

  private emitStatusChanged(payload: {
    status: UpdateStatus | null
    error?: string | null
    info?: VersionInfo | null
    type?: string
  }): void {
    this.publishEvent('upgrade.status.changed', {
      ...payload,
      version: Date.now()
    })
  }

  private emitProgress(progress: UpdateProgress): void {
    this.publishEvent('upgrade.progress', {
      ...progress,
      version: Date.now()
    })
  }

  private emitWillRestart(): void {
    this.publishEvent('upgrade.willRestart', {
      version: Date.now()
    })
  }

  private emitError(error: string): void {
    this.publishEvent('upgrade.error', {
      error,
      version: Date.now()
    })
  }

  private readonly autoUpdater: UpdaterBackendPort | null

  constructor(
    private readonly settings: UpdateSettings,
    private readonly isPrivacyModeEnabled: () => boolean,
    requestUpdateInstall: (installAction: () => void) => Promise<void>,
    private readonly publishEvent: DeepchatEventPublisher,
    private readonly observeFailure: (observation: UpgradeFailureObservation) => void = () =>
      undefined
  ) {
    this.requestUpdateInstall = requestUpdateInstall
    this._updateMarkerPath = getUpdateMarkerFilePath()
    this.autoUpdater = getHostPorts().updaterBackend?.() ?? null

    if (this.autoUpdater) {
      const autoUpdater = this.autoUpdater
      autoUpdater.autoDownload = false
      autoUpdater.allowDowngrade = false
      autoUpdater.autoInstallOnAppQuit = true

      autoUpdater.on('error', (rawError) => {
        const e = rawError instanceof Error ? rawError : new Error(String(rawError))
        const operation = this.currentUpdaterOperation()
        this.notifyUpdaterFailure(
          operation,
          operation === 'check' || operation === 'download' ? 'provider' : 'unknown'
        )
        logger.info('自动更新失败', e.message)
        this._lock = false
        this._status = 'error'
        this._error = e.message
        this.emitStatusChanged({
          status: this._status,
          error: this._error,
          info: this._versionInfo
        })
      })

      autoUpdater.on('checking-for-update', () => {
        logger.info('正在检查更新')
      })

      autoUpdater.on('update-not-available', () => {
        logger.info('无可用更新')
        this._lock = false
        this._status = 'not-available'
        this._error = null
        this._progress = null
        this._versionInfo = null
        this.emitStatusChanged({
          status: this._status,
          type: this._lastCheckType
        })
      })

      autoUpdater.on('update-available', (rawInfo) => {
        const info = rawInfo as UpdateInfo
        logger.info('检测到新版本', info)
        this._lock = false

        const currentVersion = getHostPorts().paths.getVersion()
        const remoteVersion = info?.version || ''

        let isDowngradeOrSame = false
        try {
          if (!remoteVersion) {
            isDowngradeOrSame = true
          } else if (compare(remoteVersion, currentVersion, '<=')) {
            isDowngradeOrSame = true
          }
        } catch (e) {
          console.warn('版本号对比失败，忽略此次更新提示', currentVersion, remoteVersion, e)
          isDowngradeOrSame = true
        }

        if (isDowngradeOrSame) {
          logger.info('忽略降级或同版本的更新提示', {
            current: currentVersion,
            remote: remoteVersion
          })
          this._status = 'not-available'
          this._error = null
          this._progress = null
          this._versionInfo = null
          this.emitStatusChanged({
            status: this._status,
            type: this._lastCheckType
          })
          return
        }

        this._versionInfo = toVersionInfo(info)
        this._error = null
        this._progress = null

        if (this._previousUpdateFailed) {
          logger.info('上次更新失败，本次不进行自动更新，改为手动更新')
          this._status = 'error'
          this._error = '自动更新可能不稳定，请手动下载更新'
          this.emitStatusChanged({
            status: this._status,
            error: this._error,
            info: this._versionInfo
          })
          return
        }

        this._status = 'available'
        this.emitStatusChanged({
          status: this._status,
          info: this._versionInfo
        })

        if (this._lastCheckType === 'autoCheck') {
          this.startDownloadUpdate()
        }
      })

      autoUpdater.on('download-progress', (rawProgress) => {
        const progressObj = rawProgress as UpdateProgress
        this._lock = true
        this._status = 'downloading'
        this._progress = {
          bytesPerSecond: progressObj.bytesPerSecond,
          percent: progressObj.percent,
          transferred: progressObj.transferred,
          total: progressObj.total
        }
        this.emitStatusChanged({
          status: this._status,
          info: this._versionInfo
        })
        this.emitProgress(this._progress)
      })

      autoUpdater.on('update-downloaded', (rawInfo) => {
        const info = rawInfo as UpdateInfo
        logger.info('更新下载完成', info)
        this.markUpdateDownloaded(info)
      })
    }

    this.checkPendingUpdate()
  }

  private checkPendingUpdate(): void {
    try {
      if (fs.existsSync(this._updateMarkerPath)) {
        const content = fs.readFileSync(this._updateMarkerPath, 'utf8')
        const updateInfo = JSON.parse(content)
        const currentVersion = getHostPorts().paths.getVersion()
        logger.info('检查未完成的更新', updateInfo, currentVersion)

        if (updateInfo.version === currentVersion) {
          fs.unlinkSync(this._updateMarkerPath)
          return
        }

        const markerVersion = typeof updateInfo.version === 'string' ? updateInfo.version : ''
        if (markerVersion) {
          const markerIsPre = isPrereleaseVersion(markerVersion)
          const currentIsPre = isPrereleaseVersion(currentVersion)
          if (markerIsPre !== currentIsPre) {
            logger.info('忽略跨渠道的旧 update marker', { marker: markerVersion, currentVersion })
            fs.unlinkSync(this._updateMarkerPath)
            return
          }
        }

        logger.info('检测到未完成的更新', updateInfo.version)
        this._status = 'error'
        this._error = '上次自动更新未完成'
        this._versionInfo = updateInfo
        this._previousUpdateFailed = true
        this.notifyFailure('install_verification', 'unknown')

        fs.unlinkSync(this._updateMarkerPath)

        this.emitStatusChanged({
          status: this._status,
          error: this._error,
          info: {
            version: updateInfo.version,
            releaseDate: updateInfo.releaseDate,
            releaseNotes: updateInfo.releaseNotes,
            githubUrl: updateInfo.githubUrl,
            downloadUrl: updateInfo.downloadUrl
          }
        })
      }
    } catch (error) {
      this.notifyFailure('marker_reconcile', 'unknown')
      console.error('检查未完成更新失败', error)
      try {
        if (fs.existsSync(this._updateMarkerPath)) {
          fs.unlinkSync(this._updateMarkerPath)
        }
      } catch (e) {
        console.error('删除更新标记文件失败', e)
      }
    }
  }

  private writeUpdateMarker(version: string): void {
    try {
      const updateInfo = {
        version,
        releaseDate: this._versionInfo?.releaseDate || '',
        releaseNotes: this._versionInfo?.releaseNotes || '',
        githubUrl: this._versionInfo?.githubUrl || '',
        downloadUrl: this._versionInfo?.downloadUrl || '',
        timestamp: Date.now()
      }

      fs.writeFileSync(this._updateMarkerPath, JSON.stringify(updateInfo, null, 2), 'utf8')
      logger.info('写入更新标记文件成功', this._updateMarkerPath)
    } catch (error) {
      this.notifyFailure('marker_write', 'persistence')
      console.error('写入更新标记文件失败', error)
    }
  }

  private markUpdateDownloaded(info?: UpdateInfo): void {
    this._isMockUpdate = false
    this._lock = false
    this._status = 'downloaded'
    this._error = null
    this._progress = null

    if (!this._versionInfo && info) {
      this._versionInfo = toVersionInfo(info)
    }

    if (!this._versionInfo) {
      this.notifyFailure('download', 'unknown')
      console.warn('Downloaded update is missing version info, skipping renderer broadcast.')
      return
    }

    this.writeUpdateMarker(this._versionInfo.version)
    this.emitStatusChanged({
      status: this._status,
      info: this._versionInfo
    })
  }

  handleAppFocus(): void {
    if (this.isPrivacyModeEnabled()) {
      return
    }

    const now = Date.now()
    const twelveHoursInMs = 12 * 60 * 60 * 1000
    if (now - this._lastCheckTime > twelveHoursInMs) {
      this.checkUpdate('autoCheck')
    }
  }

  async checkUpdate(type?: string): Promise<void> {
    if (this._lock) {
      return
    }

    const checkType = type ?? 'manualCheck'
    this._activeCheckOperations += 1
    try {
      this._status = 'checking'
      this._error = null
      this._progress = null
      this._lastCheckType = checkType
      this._checkFailureObserved = false
      this.emitStatusChanged({
        status: this._status
      })

      if (!this.autoUpdater) {
        this._status = 'not-available'
        this.emitStatusChanged({ status: this._status, type: this._lastCheckType })
        return
      }
      const updateChannel = normalizeUpdateChannel(this.settings.getChannel())
      this.autoUpdater.allowPrerelease = updateChannel === UPDATE_CHANNEL_BETA
      this.autoUpdater.channel =
        updateChannel === UPDATE_CHANNEL_BETA ? UPDATE_CHANNEL_BETA : 'latest'

      await this.autoUpdater.checkForUpdates()
      this._lastCheckTime = Date.now()
      this._automaticCheckFailureActive = false
    } catch (error: unknown) {
      this.notifyUpdaterFailure('check', 'unknown')
      this._status = 'error'
      this._error = error instanceof Error ? error.message : String(error)
      this.emitStatusChanged({
        status: this._status,
        error: this._error
      })
    } finally {
      if (this._activeCheckOperations > 0) this._activeCheckOperations -= 1
    }
  }

  getUpdateStatus() {
    return {
      status: this._status,
      progress: this._progress,
      error: this._error,
      updateInfo: this._versionInfo
        ? {
            version: this._versionInfo.version,
            releaseDate: this._versionInfo.releaseDate,
            releaseNotes: this._versionInfo.releaseNotes,
            githubUrl: this._versionInfo.githubUrl,
            downloadUrl: this._versionInfo.downloadUrl
          }
        : null
    }
  }

  async goDownloadUpgrade(type: 'github' | 'official'): Promise<void> {
    const githubFallbackUrl = `https://github.com/${GITHUB_OWNER}/${GITHUB_REPO}/releases`
    if (type === 'github') {
      const url = this._versionInfo?.githubUrl || githubFallbackUrl
      if (url) {
        void getHostPorts().shell.openExternal(url)
      }
    } else if (type === 'official') {
      const url = this._versionInfo?.downloadUrl || OFFICIAL_DOWNLOAD_URL
      if (url) {
        void getHostPorts().shell.openExternal(url)
      }
    }
  }

  startDownloadUpdate(): boolean {
    if (this._status !== 'available') {
      return false
    }
    this._downloadFailureObserved = false
    try {
      this._status = 'downloading'
      this._downloadOperationActive = true
      this.emitStatusChanged({
        status: this._status,
        info: this._versionInfo
      })
      if (!this.autoUpdater) {
        this._downloadOperationActive = false
        return false
      }
      void this.autoUpdater
        .downloadUpdate()
        .then(() => {
          if (this._status !== 'downloaded') {
            logger.info(
              'downloadUpdate resolved before update-downloaded event, applying fallback downloaded status'
            )
            this.markUpdateDownloaded()
          }
        })
        .catch((error: unknown) => {
          this.notifyUpdaterFailure('download', 'provider')
          this._lock = false
          this._status = 'error'
          this._error = error instanceof Error ? error.message : String(error)
          this.emitStatusChanged({
            status: this._status,
            error: this._error,
            info: this._versionInfo
          })
        })
        .finally(() => {
          this._downloadOperationActive = false
        })
      return true
    } catch (error: unknown) {
      this._downloadOperationActive = false
      this.notifyUpdaterFailure('download', 'unknown')
      this._status = 'error'
      this._error = error instanceof Error ? error.message : String(error)
      this.emitStatusChanged({
        status: this._status,
        error: this._error
      })
      return false
    }
  }

  private _doQuitAndInstall(): void {
    logger.info('Preparing to quit and install update')
    this.beginInstallFlow(() => {
      if (!this.autoUpdater) {
        return
      }
      if (process.platform === 'darwin') {
        logger.info('macOS update: calling quitAndInstall with forceRunAfter=true')
        this.autoUpdater.quitAndInstall(false, true)
        return
      }

      logger.info(`${process.platform} update: calling quitAndInstall`)
      this.autoUpdater.quitAndInstall()
    })
  }

  private _doMockQuitAndInstall(): void {
    logger.info('Preparing to run mock update restart flow')
    this.beginInstallFlow(() => {
      logger.info('Mock update: relaunching app instead of invoking installer')
      getHostPorts().lifecycle.relaunch()
      getHostPorts().lifecycle.exit()
    })
  }

  private beginInstallFlow(installAction: () => void): void {
    this._installFailureObserved = false
    this.emitWillRestart()
    this.setUpdatingFlag(true)
    void this.requestUpdateInstall(installAction).catch((error) => {
      this.notifyUpdaterFailure('install', 'unknown')
      console.error('Failed to start update installation flow', error)
      this.setUpdatingFlag(false)
      this.emitError(error instanceof Error ? error.message : String(error))
    })
  }

  mockDownloadedUpdate(): boolean {
    this._isMockUpdate = true
    this._lock = false
    this._status = 'downloaded'
    this._error = null
    this._progress = null
    this._versionInfo = {
      version: '9.9.9-mock',
      releaseDate: '2026-04-16',
      releaseNotes:
        '## Mock Update\n\n- Simulates a downloaded update.\n- Uses the real restart/install UI flow.\n- Intended for floating window shutdown verification.',
      githubUrl: '',
      downloadUrl: '',
      isMock: true
    }

    this.emitStatusChanged({
      status: this._status,
      info: this._versionInfo
    })
    return true
  }

  clearMockUpdate(): boolean {
    if (!this._isMockUpdate) {
      return false
    }

    this._isMockUpdate = false
    this._lock = false
    this._status = 'not-available'
    this._error = null
    this._progress = null
    this._versionInfo = null

    this.emitStatusChanged({
      status: this._status
    })
    return true
  }

  restartToUpdate(): boolean {
    logger.info('重启并更新')
    if (this._status !== 'downloaded') {
      this.emitError('更新尚未下载完成')
      return false
    }
    try {
      if (this._isMockUpdate) {
        this._doMockQuitAndInstall()
        return true
      }

      this._doQuitAndInstall()
      return true
    } catch (e) {
      this.notifyUpdaterFailure('install', 'unknown')
      console.error('重启更新失败', e)
      this.emitError(e instanceof Error ? e.message : String(e))
      return false
    }
  }

  restartApp(): void {
    try {
      this.emitWillRestart()
      setTimeout(() => {
        try {
          getHostPorts().lifecycle.relaunch()
          getHostPorts().lifecycle.exit()
        } catch (error) {
          this.reportRestartFailure(error)
        }
      }, 1000)
    } catch (error) {
      this.reportRestartFailure(error)
    }
  }

  private setUpdatingFlag(updating: boolean): void {
    this._isUpdating = updating
  }

  isUpdatingInProgress(): boolean {
    return this._isUpdating
  }

  private reportRestartFailure(error: unknown): void {
    this.notifyFailure('runtime', 'unknown')
    console.error('重启失败', error)
    this.emitError(error instanceof Error ? error.message : String(error))
  }

  private notifyFailure(
    operation: UpgradeFailureObservation['operation'],
    errorCategory: UpgradeFailureObservation['errorCategory']
  ): void {
    try {
      this.observeFailure({ operation, errorCategory })
    } catch {}
  }

  private currentUpdaterOperation(): 'check' | 'download' | 'install' | 'runtime' {
    let operation: 'check' | 'download' | 'install' | undefined
    let activeOperations = 0
    if (this._isUpdating) {
      operation = 'install'
      activeOperations += 1
    }
    if (this._downloadOperationActive) {
      operation = 'download'
      activeOperations += 1
    }
    if (this._activeCheckOperations > 0) {
      operation = 'check'
      activeOperations += 1
    }
    return activeOperations === 1 && operation ? operation : 'runtime'
  }

  private notifyUpdaterFailure(
    operation: 'check' | 'download' | 'install' | 'runtime',
    errorCategory: 'provider' | 'unknown'
  ): void {
    if (operation === 'check') {
      if (this._checkFailureObserved) return
      this._checkFailureObserved = true
    }
    if (operation === 'check' && this._lastCheckType === 'autoCheck') {
      if (this._automaticCheckFailureActive) return
      this._automaticCheckFailureActive = true
    }
    if (operation === 'download') {
      if (this._downloadFailureObserved) return
      this._downloadFailureObserved = true
    }
    if (operation === 'install') {
      if (this._installFailureObserved) return
      this._installFailureObserved = true
    }
    this.notifyFailure(operation, errorCategory)
  }
}

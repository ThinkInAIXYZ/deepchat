import { existsSync } from 'node:fs'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const {
  autoUpdaterState,
  publishEventMock,
  requestUpdateInstallMock,
  appQuitMock,
  appRelaunchMock,
  appExitMock,
  appGetPathMock,
  appGetVersionMock
} = vi.hoisted(() => {
  const autoUpdaterState = {
    listeners: new Map<string, (...args: unknown[]) => void>(),
    reset() {
      this.listeners.clear()
    }
  }
  return {
    autoUpdaterState,
    publishEventMock: vi.fn(),
    requestUpdateInstallMock: vi.fn(async (installAction: () => void) => installAction()),
    appQuitMock: vi.fn(),
    appRelaunchMock: vi.fn(),
    appExitMock: vi.fn(),
    appGetPathMock: vi.fn(() => ''),
    appGetVersionMock: vi.fn(() => '1.0.0')
  }
})

vi.mock('electron', () => ({
  app: {
    getPath: appGetPathMock,
    getVersion: appGetVersionMock,
    quit: appQuitMock,
    relaunch: appRelaunchMock,
    exit: appExitMock
  },
  shell: {
    openExternal: vi.fn()
  }
}))

vi.mock('electron-updater', () => ({
  default: {
    autoUpdater: {
      autoDownload: false,
      allowDowngrade: false,
      autoInstallOnAppQuit: true,
      allowPrerelease: false,
      channel: 'latest',
      on: vi.fn((event: string, handler: (...args: unknown[]) => void) => {
        autoUpdaterState.listeners.set(event, handler)
      }),
      checkForUpdates: vi.fn(),
      downloadUpdate: vi.fn(),
      quitAndInstall: vi.fn()
    }
  }
}))

vi.unmock('fs')

import electronUpdater from 'electron-updater'
import { UpgradeService } from '../../../src/main/upgrade'

describe('UpgradeService', () => {
  let userDataDirectory: string

  beforeEach(async () => {
    vi.useFakeTimers()
    autoUpdaterState.reset()
    publishEventMock.mockReset()
    requestUpdateInstallMock.mockReset()
    requestUpdateInstallMock.mockImplementation(async (installAction: () => void) =>
      installAction()
    )
    appQuitMock.mockReset()
    appRelaunchMock.mockReset()
    appExitMock.mockReset()
    appGetPathMock.mockReset()
    userDataDirectory = await mkdtemp(path.join(os.tmpdir(), 'deepchat-upgrade-service-'))
    appGetPathMock.mockReturnValue(userDataDirectory)
    appGetVersionMock.mockReset()
    appGetVersionMock.mockReturnValue('1.0.0')
    vi.mocked(electronUpdater.autoUpdater.checkForUpdates).mockReset()
    vi.mocked(electronUpdater.autoUpdater.downloadUpdate).mockReset()
  })

  afterEach(async () => {
    vi.clearAllTimers()
    vi.useRealTimers()
    await rm(userDataDirectory, { recursive: true, force: true })
  })

  it('relaunches the app for mock downloaded updates without calling quitAndInstall', async () => {
    const settings = {
      getChannel: vi.fn(() => 'stable')
    } as any

    const service = new UpgradeService(
      settings,
      () => false,
      requestUpdateInstallMock,
      publishEventMock
    )

    expect(service.mockDownloadedUpdate()).toBe(true)
    expect(service.restartToUpdate()).toBe(true)

    expect(requestUpdateInstallMock).toHaveBeenCalledTimes(1)
    await Promise.resolve()

    expect(appRelaunchMock).toHaveBeenCalledTimes(1)
    expect(appExitMock).toHaveBeenCalledTimes(1)
    expect(electronUpdater.autoUpdater.quitAndInstall).not.toHaveBeenCalled()
  })

  it('skips app-focus auto check when privacy mode is enabled', () => {
    const settings = {
      getChannel: vi.fn(() => 'stable')
    } as any

    const service = new UpgradeService(
      settings,
      () => true,
      requestUpdateInstallMock,
      publishEventMock
    )
    const checkSpy = vi.spyOn(service, 'checkUpdate').mockResolvedValue(undefined)

    service.handleAppFocus()

    expect(checkSpy).not.toHaveBeenCalled()
    expect(electronUpdater.autoUpdater.checkForUpdates).not.toHaveBeenCalled()
  })

  it('keeps manual update checks available while privacy mode is enabled', async () => {
    const settings = {
      getChannel: vi.fn(() => 'stable')
    } as any

    vi.mocked(electronUpdater.autoUpdater.checkForUpdates).mockResolvedValue(undefined as never)

    const service = new UpgradeService(
      settings,
      () => true,
      requestUpdateInstallMock,
      publishEventMock
    )

    await service.checkUpdate()

    expect(electronUpdater.autoUpdater.checkForUpdates).toHaveBeenCalledTimes(1)
  })

  it('reports one diagnostic episode for concurrent and repeated automatic check failures', async () => {
    const settings = {
      getChannel: vi.fn(() => 'stable')
    } as any
    const observeFailure = vi.fn()
    vi.mocked(electronUpdater.autoUpdater.checkForUpdates).mockRejectedValue(
      new Error('automatic check failed')
    )
    const service = new UpgradeService(
      settings,
      () => false,
      requestUpdateInstallMock,
      publishEventMock,
      observeFailure
    )

    await Promise.all([service.checkUpdate('autoCheck'), service.checkUpdate('autoCheck')])
    await service.checkUpdate('autoCheck')

    expect(electronUpdater.autoUpdater.checkForUpdates).toHaveBeenCalledTimes(3)
    expect(observeFailure).toHaveBeenCalledOnce()
    expect(service.getUpdateStatus().status).toBe('error')
  })

  it('deduplicates one download failure reported by updater event and promise rejection', async () => {
    const settings = {
      getChannel: vi.fn(() => 'stable')
    } as any
    const observeFailure = vi.fn()
    const service = new UpgradeService(
      settings,
      () => false,
      requestUpdateInstallMock,
      publishEventMock,
      observeFailure
    )
    const errorHandler = autoUpdaterState.listeners.get('error')
    vi.mocked(electronUpdater.autoUpdater.downloadUpdate).mockImplementation(async () => {
      autoUpdaterState.listeners.get('update-downloaded')!({
        version: '1.1.0',
        releaseDate: '2026-08-01',
        releaseNotes: ''
      })
      errorHandler!(new Error('SECRET_EVENT_DOWNLOAD_ERROR'))
      throw new Error('SECRET_REJECTED_DOWNLOAD_ERROR')
    })
    autoUpdaterState.listeners.get('update-available')!({
      version: '1.1.0',
      releaseDate: '2026-08-01',
      releaseNotes: ''
    })

    expect(service.startDownloadUpdate()).toBe(true)
    await Promise.resolve()
    await Promise.resolve()

    expect(observeFailure).toHaveBeenCalledOnce()
    expect(observeFailure).toHaveBeenCalledWith({
      operation: 'download',
      errorCategory: 'provider'
    })
    expect(JSON.stringify(observeFailure.mock.calls)).not.toContain('SECRET_')
  })

  it('reports install handoff failures and restores the updating flag', async () => {
    const settings = {
      getChannel: vi.fn(() => 'stable')
    } as any
    const observeFailure = vi.fn()
    requestUpdateInstallMock.mockRejectedValue(new Error('SECRET_INSTALL_ERROR'))
    const service = new UpgradeService(
      settings,
      () => false,
      requestUpdateInstallMock,
      publishEventMock,
      observeFailure
    )
    ;(service as any)._status = 'downloaded'

    expect(service.restartToUpdate()).toBe(true)
    await Promise.resolve()
    await Promise.resolve()

    expect(service.isUpdatingInProgress()).toBe(false)
    expect(observeFailure).toHaveBeenCalledOnce()
    expect(observeFailure).toHaveBeenCalledWith({
      operation: 'install',
      errorCategory: 'unknown'
    })
    expect(JSON.stringify(observeFailure.mock.calls)).not.toContain('SECRET_INSTALL_ERROR')
  })

  it.each([
    ['relaunch', appRelaunchMock],
    ['exit', appExitMock]
  ])('contains delayed app %s failures during a normal restart', async (_phase, fail) => {
    const settings = {
      getChannel: vi.fn(() => 'stable')
    } as any
    const observeFailure = vi.fn()
    fail.mockImplementationOnce(() => {
      throw new Error('SECRET_DELAYED_RESTART_ERROR')
    })
    const service = new UpgradeService(
      settings,
      () => false,
      requestUpdateInstallMock,
      publishEventMock,
      observeFailure
    )

    service.restartApp()
    await vi.advanceTimersByTimeAsync(1000)

    expect(observeFailure).toHaveBeenCalledOnce()
    expect(observeFailure).toHaveBeenCalledWith({
      operation: 'runtime',
      errorCategory: 'unknown'
    })
    expect(JSON.stringify(observeFailure.mock.calls)).not.toContain('SECRET_DELAYED_RESTART_ERROR')
    expect(publishEventMock).toHaveBeenCalledWith(
      'upgrade.error',
      expect.objectContaining({ error: 'SECRET_DELAYED_RESTART_ERROR' })
    )
  })

  it('restores a valid persisted update marker with a string releaseDate', async () => {
    const markerPath = path.join(userDataDirectory, 'auto_update_marker.json')
    await writeFile(
      markerPath,
      JSON.stringify({
        version: '1.1.0',
        releaseDate: '2026-07-25T11:28:19.451Z',
        releaseNotes: 'Release notes',
        githubUrl: 'https://github.com/ThinkInAIXYZ/deepchat/releases/tag/v1.1.0',
        downloadUrl: 'https://deepchatai.cn/#/download',
        timestamp: Date.now()
      })
    )

    const settings = {
      getChannel: vi.fn(() => 'stable')
    } as any
    const observeFailure = vi.fn(() => {
      throw new Error('diagnostic sink failed')
    })

    const service = new UpgradeService(
      settings,
      () => false,
      requestUpdateInstallMock,
      publishEventMock,
      observeFailure
    )

    expect((service as any)._status).toBe('error')
    expect((service as any)._previousUpdateFailed).toBe(true)
    expect(observeFailure).toHaveBeenCalledOnce()
    expect(observeFailure).toHaveBeenCalledWith({
      operation: 'install_verification',
      errorCategory: 'unknown'
    })
    expect(JSON.stringify(observeFailure.mock.calls)).not.toContain('Release notes')
    expect(JSON.stringify(observeFailure.mock.calls)).not.toContain('deepchatai.cn')
    expect(publishEventMock).toHaveBeenCalledWith(
      'upgrade.status.changed',
      expect.objectContaining({
        status: 'error',
        info: expect.objectContaining({
          version: '1.1.0',
          releaseDate: '2026-07-25T11:28:19.451Z'
        })
      })
    )
    expect(existsSync(markerPath)).toBe(false)
  })
})

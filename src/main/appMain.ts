import { app, dialog } from 'electron'
import { installElectronHostPorts } from './host/electronHost'
import { StartupWorkloadCoordinator } from './app/startupWorkloadCoordinator'
import { registerMcpAppScheme, registerWorkspacePreviewSchemes } from './app/protocols'
import {
  findDeepLinkArg,
  findStartupDeepLink,
  isDeepLinkUrl,
  storeStartupDeepLink
} from './lib/startupDeepLink'
import { isInsecureTlsAllowed } from './lib/insecureTls'
import { ensureRegularAppOnMac } from './lib/activateApp'
import { startMainProcess, type MainProcessControl } from './app/mainProcess'
import type { MainShutdownActionClaim } from './app/mainShutdownCoordinator'
import { mainLogger, reportMainProcessFatal, reportNativeMainError } from './logging'
import { classifyMainLogError, type MainLogShutdownReason } from './logging/mainLogEvents'
import { elapsedMonotonicMs, readMonotonicNow } from './lib/monotonicTime'

let appStarted = false
const APP_NAME = 'DeepChat'

export function startApp(): void {
  if (appStarted) {
    return
  }
  appStarted = true
  installElectronHostPorts()

  const e2eUserDataDir = process.env.DEEPCHAT_E2E_USER_DATA_DIR?.trim()
  if (e2eUserDataDir) {
    app.setPath('userData', e2eUserDataDir)
  }
  process.env.DEEPCHAT_USER_DATA_DIR = app.getPath('userData')

  app.setName(APP_NAME)
  if (process.platform === 'darwin') {
    if (app.isReady()) {
      ensureRegularAppOnMac()
    } else {
      app.once('ready', () => {
        ensureRegularAppOnMac()
      })
    }
  }

  registerWorkspacePreviewSchemes()
  registerMcpAppScheme()

  let mainProcess: MainProcessControl | undefined
  let allowQuit = false
  let shutdownPromise: Promise<void> | undefined
  let shutdownReason: MainLogShutdownReason = 'app_quit'

  process.on('uncaughtException', (error) => {
    reportMainProcessFatal('process.uncaught_exception', error)
  })

  process.on('unhandledRejection', (reason) => {
    reportMainProcessFatal('process.unhandled_rejection', reason)
  })

  app.commandLine.appendSwitch('autoplay-policy', 'no-user-gesture-required')
  app.commandLine.appendSwitch('webrtc-max-cpu-consumption-percentage', '100')
  app.commandLine.appendSwitch('js-flags', '--max-old-space-size=4096')
  if (isInsecureTlsAllowed()) {
    app.commandLine.appendSwitch('ignore-certificate-errors')
  }

  if (process.platform == 'win32') {
  }
  if (process.platform === 'darwin') {
    app.commandLine.appendSwitch('disable-features', 'DesktopCaptureMacV2,IOSurfaceCapturer')
  }

  const gotSingleInstanceLock = app.requestSingleInstanceLock()
  if (!gotSingleInstanceLock) {
    app.quit()
    return
  }

  const startupDeepLink = findStartupDeepLink(process.argv, process.env)
  if (startupDeepLink) {
    storeStartupDeepLink(startupDeepLink)
  }

  const focusExistingAppWindow = () => {
    mainProcess?.focusPrimaryWindow()
  }

  const routeIncomingDeeplink = (url: string) => {
    if (!isDeepLinkUrl(url)) {
      return
    }

    const normalizedUrl = storeStartupDeepLink(url)
    if (!normalizedUrl) {
      return
    }

    if (mainProcess && app.isReady()) {
      void mainProcess.handleDeepLink(normalizedUrl)
    }
  }

  app.on('open-url', (event, url) => {
    event.preventDefault()
    routeIncomingDeeplink(url)
  })

  if (gotSingleInstanceLock) {
    app.on('second-instance', (_event, commandLine) => {
      focusExistingAppWindow()

      const deepLinkUrl = findDeepLinkArg(commandLine)
      if (deepLinkUrl) {
        routeIncomingDeeplink(deepLinkUrl)
      }
    })
  }

  const startupWorkloadCoordinator = new StartupWorkloadCoordinator()
  const mainStartupRunId = startupWorkloadCoordinator.createRun('main')
  const startupStartedAt = readMonotonicNow()
  mainLogger.emit('app.startup.started', {
    startupRunId: mainStartupRunId,
    argumentCount: process.argv.length,
    deepLinkPresent: startupDeepLink !== null
  })

  const requestUpdateInstall = async (installAction: () => void): Promise<void> => {
    const activeMainProcess = mainProcess
    if (!activeMainProcess) {
      throw new Error('Cannot install update before main process startup completes')
    }
    if (shutdownPromise) {
      throw new Error('Cannot install update while application shutdown is already in progress')
    }

    activeMainProcess.clearPermissionCaches()
    let actionClaim: MainShutdownActionClaim | undefined
    shutdownPromise = (async () => {
      actionClaim = await activeMainProcess.stop('update_install')
      if (!actionClaim) {
        throw new Error('Application shutdown is already owned by another action')
      }
    })()
    try {
      await shutdownPromise
      if (!actionClaim) throw new Error('Application shutdown claim is unavailable')
      allowQuit = true
      await actionClaim.run(installAction)
    } catch (error) {
      allowQuit = false
      actionClaim?.abandon()
      shutdownPromise = undefined
      throw error
    }
  }

  app.whenReady().then(async () => {
    ensureRegularAppOnMac()
    try {
      mainProcess = await startMainProcess(
        startupWorkloadCoordinator,
        mainStartupRunId,
        requestUpdateInstall
      )
      if (!mainProcess) {
        allowQuit = true
        app.quit()
        return
      }
      const durationMs = elapsedMonotonicMs(startupStartedAt)
      mainLogger.emit('app.startup.terminal', {
        startupRunId: mainStartupRunId,
        outcome: 'completed',
        ...(durationMs === undefined ? {} : { durationMs })
      })
    } catch (error) {
      reportNativeMainError('main: Application startup failed:', error)
      const durationMs = elapsedMonotonicMs(startupStartedAt)
      mainLogger.emit('app.startup.terminal', {
        startupRunId: mainStartupRunId,
        outcome: 'failed',
        ...(durationMs === undefined ? {} : { durationMs }),
        error: classifyMainLogError(error)
      })
      dialog.showErrorBox(
        'Application startup failed',
        error instanceof Error ? error.message : String(error)
      )
      allowQuit = true
      app.quit()
    }
  })

  app.on('before-quit', (event) => {
    mainProcess?.clearPermissionCaches()
    if (allowQuit) {
      return
    }

    event.preventDefault()
    if (shutdownPromise) {
      return
    }

    shutdownPromise = (async () => {
      const activeMainProcess = mainProcess
      if (!activeMainProcess) {
        allowQuit = true
        app.quit()
        return
      }

      const confirmed = await activeMainProcess.confirmShutdown()
      if (!confirmed) {
        activeMainProcess.cancelShutdown()
        shutdownPromise = undefined
        shutdownReason = 'app_quit'
        return
      }

      let actionClaim: MainShutdownActionClaim | undefined
      try {
        actionClaim = await activeMainProcess.stop(shutdownReason)
        if (!actionClaim) {
          shutdownPromise = undefined
          shutdownReason = 'app_quit'
          return
        }
      } catch (error) {
        reportNativeMainError('main: Application shutdown teardown failed:', error)
      }

      allowQuit = true
      try {
        if (actionClaim) {
          await actionClaim.run(() => app.quit())
        } else {
          app.quit()
        }
      } catch (error) {
        reportNativeMainError('main: Application shutdown action failed:', error)
        allowQuit = false
        actionClaim?.abandon()
        shutdownPromise = undefined
        shutdownReason = 'app_quit'
      }
    })()
  })

  app.on('window-all-closed', () => {
    mainProcess?.clearPermissionCaches()
    if (!mainProcess) return

    if (!mainProcess.hasMainWindows()) {
      shutdownReason = 'all_windows_closed'
      app.quit()
    }
  })
}

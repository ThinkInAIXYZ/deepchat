import { getHostPorts } from '@/host/runtime'
import { DEEPCHAT_EVENT_CHANNEL } from '@shared/contracts/channels'
import { createDeepchatEventEnvelope } from '@shared/contracts/events'
import type {
  IShortcutPresenter,
  ITabPresenter,
  IWindowPresenter,
  IComputerUsePreviewPresenter,
  IYoBrowserPresenter
} from '@shared/types/desktop'
import type { DialogServicePort } from '@shared/types/dialog'
import { getLocaleDirection } from '@shared/locales'
import type { DesktopSettings } from './settings'
import {
  browserAttachCurrentWindowRoute,
  browserFocusContentRoute,
  browserApplyImportRoute,
  browserClearSandboxDataRoute,
  browserDismissPreviewRoute,
  browserDestroyRoute,
  browserDetachRoute,
  browserGetStatusRoute,
  browserGoBackRoute,
  browserGoForwardRoute,
  browserLoadUrlRoute,
  browserPreviewImportRoute,
  browserReloadRoute,
  browserScanImportSourcesRoute,
  browserSetPreviewModeRoute,
  browserUpdateCurrentWindowBoundsRoute,
  computerUseDismissPreviewRoute,
  computerUseSetPreviewModeRoute,
  configGetFloatingButtonRoute,
  configGetLanguageRoute,
  configGetShortcutKeysRoute,
  configGetThemeRoute,
  configResetShortcutKeysRoute,
  configSetFloatingButtonRoute,
  configSetLanguageRoute,
  configSetShortcutKeysRoute,
  configSetThemeRoute,
  dialogErrorRoute,
  dialogRespondRoute,
  shortcutDestroyRoute,
  shortcutRegisterRoute,
  shortcutUnregisterRoute,
  systemOpenSettingsRoute,
  tabCaptureCurrentAreaRoute,
  tabStitchImagesWithWatermarkRoute,
  windowCloseCurrentRoute,
  windowCloseFloatingCurrentRoute,
  windowCloseSettingsRoute,
  windowConsumePendingSettingsProviderInstallRoute,
  windowFocusMainRoute,
  windowGetCurrentStateRoute,
  windowGetRuntimeIdentityRoute,
  windowMinimizeCurrentRoute,
  windowNotifySettingsReadyRoute,
  windowPreviewFileRoute,
  windowRequeuePendingSettingsProviderInstallRoute,
  windowResumeGuidedOnboardingRoute,
  windowStartGuidedOnboardingRoute,
  windowToggleMaximizeCurrentRoute,
  type SettingsActivityInput
} from '@shared/contracts/routes'
import { DEV_EVENTS } from '../events'
import {
  createRouteMap,
  routeEntry,
  requireRendererCaller,
  type DeepchatRouteMap,
  type RouteContext
} from '@/routes/routeRegistry'
import type { DesktopSessionBinding } from '@/desktop/sessionBinding'

export function createDesktopRoutes(deps: {
  ownsDraftSession(sessionId: string, webContentsId: number): boolean
  windowPresenter: IWindowPresenter
  shortcutPresenter: IShortcutPresenter
  browserPresenter: IYoBrowserPresenter
  computerUsePreviewPresenter: IComputerUsePreviewPresenter
  desktopSessionBinding: Pick<DesktopSessionBinding, 'getActiveId'>
  tabPresenter: ITabPresenter
  dialogService: DialogServicePort
  settings: DesktopSettings
  setFloatingButtonEnabled(enabled: boolean): void
  recordActivity(input: SettingsActivityInput): void
}): DeepchatRouteMap {
  const {
    windowPresenter,
    shortcutPresenter,
    browserPresenter,
    computerUsePreviewPresenter,
    tabPresenter,
    dialogService
  } = deps
  const readWindowState = (context: RouteContext) => {
    const caller = requireRendererCaller(context)
    const window =
      caller.windowId == null
        ? null
        : (windowPresenter.getAllWindows().find((item) => item.id === caller.windowId) ?? null)
    const exists = Boolean(window && !window.isDestroyed())
    return {
      windowId: caller.windowId,
      exists,
      isMaximized: exists ? window!.isMaximized() : false,
      isFullScreen: exists ? window!.isFullScreen() : false,
      isFocused: exists ? windowPresenter.isMainWindowFocused(caller.windowId!) : false
    }
  }
  const readBrowserStatus = async (sessionId: string) =>
    await browserPresenter.getBrowserStatus(sessionId)
  const readLanguage = () => {
    const locale = deps.settings.getLanguage()
    return {
      requestedLanguage: deps.settings.getRequestedLanguage(),
      locale,
      direction: getLocaleDirection(locale)
    }
  }
  const readTheme = () => ({
    theme: deps.settings.getTheme(),
    isDark: deps.settings.getCurrentThemeIsDark()
  })

  return createRouteMap([
    routeEntry(configGetLanguageRoute, async (rawInput) => {
      configGetLanguageRoute.input.parse(rawInput)
      return configGetLanguageRoute.output.parse(readLanguage())
    }),
    routeEntry(configSetLanguageRoute, async (rawInput) => {
      const input = configSetLanguageRoute.input.parse(rawInput)
      deps.settings.setLanguage(input.language)
      return configSetLanguageRoute.output.parse(readLanguage())
    }),
    routeEntry(configGetThemeRoute, async (rawInput) => {
      configGetThemeRoute.input.parse(rawInput)
      return configGetThemeRoute.output.parse(readTheme())
    }),
    routeEntry(configSetThemeRoute, async (rawInput) => {
      const input = configSetThemeRoute.input.parse(rawInput)
      deps.settings.setTheme(input.theme)
      return configSetThemeRoute.output.parse(readTheme())
    }),
    routeEntry(configGetFloatingButtonRoute, async (rawInput) => {
      configGetFloatingButtonRoute.input.parse(rawInput)
      return configGetFloatingButtonRoute.output.parse({
        enabled: deps.settings.getFloatingButtonEnabled()
      })
    }),
    routeEntry(configSetFloatingButtonRoute, async (rawInput) => {
      const input = configSetFloatingButtonRoute.input.parse(rawInput)
      deps.settings.setFloatingButtonEnabled(input.enabled)
      deps.setFloatingButtonEnabled(input.enabled)
      return configSetFloatingButtonRoute.output.parse({
        enabled: deps.settings.getFloatingButtonEnabled()
      })
    }),
    routeEntry(configGetShortcutKeysRoute, async (rawInput) => {
      configGetShortcutKeysRoute.input.parse(rawInput)
      return configGetShortcutKeysRoute.output.parse({
        shortcuts: deps.settings.getShortcutKeys()
      })
    }),
    routeEntry(configSetShortcutKeysRoute, async (rawInput) => {
      const input = configSetShortcutKeysRoute.input.parse(rawInput)
      deps.settings.setShortcutKeys(input.shortcuts)
      return configSetShortcutKeysRoute.output.parse({
        shortcuts: deps.settings.getShortcutKeys()
      })
    }),
    routeEntry(configResetShortcutKeysRoute, async (rawInput) => {
      configResetShortcutKeysRoute.input.parse(rawInput)
      deps.settings.resetShortcutKeys()
      deps.recordActivity({
        category: 'shortcut',
        action: 'reset',
        targetType: 'shortcut',
        targetLabel: 'Shortcuts',
        routeName: 'settings-shortcut',
        summaryKey: 'settings.controlCenter.activity.settingUpdated',
        summaryParams: { key: 'shortcuts' }
      })
      return configResetShortcutKeysRoute.output.parse({
        shortcuts: deps.settings.getShortcutKeys()
      })
    }),
    routeEntry(shortcutRegisterRoute, async (rawInput) => {
      shortcutRegisterRoute.input.parse(rawInput)
      shortcutPresenter.registerShortcuts()
      return shortcutRegisterRoute.output.parse({ registered: true })
    }),
    routeEntry(shortcutUnregisterRoute, async (rawInput) => {
      shortcutUnregisterRoute.input.parse(rawInput)
      shortcutPresenter.unregisterShortcuts()
      return shortcutUnregisterRoute.output.parse({ unregistered: true })
    }),
    routeEntry(shortcutDestroyRoute, async (rawInput) => {
      shortcutDestroyRoute.input.parse(rawInput)
      shortcutPresenter.destroy()
      return shortcutDestroyRoute.output.parse({ destroyed: true })
    }),
    routeEntry(windowGetCurrentStateRoute, async (rawInput, context) => {
      windowGetCurrentStateRoute.input.parse(rawInput)
      return windowGetCurrentStateRoute.output.parse({ state: readWindowState(context) })
    }),
    routeEntry(windowGetRuntimeIdentityRoute, async (rawInput, context) => {
      windowGetRuntimeIdentityRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      return windowGetRuntimeIdentityRoute.output.parse({
        windowId: caller.windowId,
        webContentsId: caller.webContentsId
      })
    }),
    routeEntry(windowMinimizeCurrentRoute, async (rawInput, context) => {
      windowMinimizeCurrentRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      if (caller.windowId != null) windowPresenter.minimize(caller.windowId)
      return windowMinimizeCurrentRoute.output.parse({ state: readWindowState(context) })
    }),
    routeEntry(windowToggleMaximizeCurrentRoute, async (rawInput, context) => {
      windowToggleMaximizeCurrentRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      if (caller.windowId != null) windowPresenter.maximize(caller.windowId)
      return windowToggleMaximizeCurrentRoute.output.parse({ state: readWindowState(context) })
    }),
    routeEntry(windowCloseCurrentRoute, async (rawInput, context) => {
      windowCloseCurrentRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      if (caller.windowId == null) return windowCloseCurrentRoute.output.parse({ closed: false })
      windowPresenter.close(caller.windowId)
      return windowCloseCurrentRoute.output.parse({ closed: true })
    }),
    routeEntry(windowCloseFloatingCurrentRoute, async (rawInput, context) => {
      windowCloseFloatingCurrentRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      const window = windowPresenter.getFloatingChatWindow()?.getWindow() ?? null
      if (!window || window.isDestroyed() || window.webContents.id !== caller.webContentsId) {
        return windowCloseFloatingCurrentRoute.output.parse({ closed: false })
      }
      windowPresenter.hide(window.id)
      return windowCloseFloatingCurrentRoute.output.parse({ closed: true })
    }),
    routeEntry(windowPreviewFileRoute, async (rawInput) => {
      const input = windowPreviewFileRoute.input.parse(rawInput)
      windowPresenter.previewFile(input.filePath)
      return windowPreviewFileRoute.output.parse({ previewed: true })
    }),
    routeEntry(windowCloseSettingsRoute, async (rawInput) => {
      windowCloseSettingsRoute.input.parse(rawInput)
      const closed = windowPresenter.getSettingsWindowId() != null
      windowPresenter.closeSettingsWindow()
      return windowCloseSettingsRoute.output.parse({ closed })
    }),
    routeEntry(windowFocusMainRoute, async (rawInput) => {
      windowFocusMainRoute.input.parse(rawInput)
      return windowFocusMainRoute.output.parse({ focused: windowPresenter.focusMainWindow() })
    }),
    routeEntry(windowNotifySettingsReadyRoute, async (rawInput, context) => {
      windowNotifySettingsReadyRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      windowPresenter.notifySettingsReady(caller.webContentsId)
      return windowNotifySettingsReadyRoute.output.parse({ notified: true })
    }),
    routeEntry(windowConsumePendingSettingsProviderInstallRoute, async (rawInput) => {
      windowConsumePendingSettingsProviderInstallRoute.input.parse(rawInput)
      return windowConsumePendingSettingsProviderInstallRoute.output.parse({
        preview: windowPresenter.consumePendingSettingsProviderInstall()
      })
    }),
    routeEntry(windowRequeuePendingSettingsProviderInstallRoute, async (rawInput) => {
      const input = windowRequeuePendingSettingsProviderInstallRoute.input.parse(rawInput)
      windowPresenter.setPendingSettingsProviderInstall(input.preview)
      return windowRequeuePendingSettingsProviderInstallRoute.output.parse({ queued: true })
    }),
    routeEntry(windowResumeGuidedOnboardingRoute, async (rawInput) => {
      windowResumeGuidedOnboardingRoute.input.parse(rawInput)
      const focused = windowPresenter.focusMainWindow()
      const requested = focused
        ? await windowPresenter.sendToMainWindow(
            DEEPCHAT_EVENT_CHANNEL,
            createDeepchatEventEnvelope('appRuntime.guidedOnboardingResumeRequested', {})
          )
        : false
      return windowResumeGuidedOnboardingRoute.output.parse({ requested, focused })
    }),
    routeEntry(windowStartGuidedOnboardingRoute, async (rawInput) => {
      windowStartGuidedOnboardingRoute.input.parse(rawInput)
      if (!import.meta.env?.DEV || getHostPorts().paths.isPackaged()) {
        return windowStartGuidedOnboardingRoute.output.parse({ started: false, focused: false })
      }
      await windowPresenter.sendToAllWindows(DEV_EVENTS.START_GUIDED_ONBOARDING)
      return windowStartGuidedOnboardingRoute.output.parse({
        started: true,
        focused: windowPresenter.focusMainWindow()
      })
    }),
    routeEntry(browserGetStatusRoute, async (rawInput) => {
      const input = browserGetStatusRoute.input.parse(rawInput)
      return browserGetStatusRoute.output.parse({
        status: await readBrowserStatus(input.sessionId)
      })
    }),
    routeEntry(browserLoadUrlRoute, async (rawInput, context) => {
      const input = browserLoadUrlRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      const browser = browserPresenter as IYoBrowserPresenter & {
        loadUrl(
          sessionId: string,
          url: string,
          timeoutMs?: number,
          hostWindowId?: number
        ): Promise<Awaited<ReturnType<IYoBrowserPresenter['getBrowserStatus']>>>
      }
      return browserLoadUrlRoute.output.parse({
        status: await browser.loadUrl(
          input.sessionId,
          input.url,
          input.timeoutMs,
          caller.windowId ?? undefined
        )
      })
    }),
    routeEntry(browserFocusContentRoute, async (rawInput, context) => {
      const input = browserFocusContentRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      const active =
        deps.desktopSessionBinding.getActiveId(caller.webContentsId) === input.sessionId ||
        deps.ownsDraftSession(input.sessionId, caller.webContentsId)
      return browserFocusContentRoute.output.parse({
        focused:
          caller.windowId != null &&
          active &&
          browserPresenter.focusSessionBrowser(input.sessionId, caller.windowId)
      })
    }),
    routeEntry(browserAttachCurrentWindowRoute, async (rawInput, context) => {
      const input = browserAttachCurrentWindowRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      if (caller.windowId == null) {
        return browserAttachCurrentWindowRoute.output.parse({ attached: false })
      }
      return browserAttachCurrentWindowRoute.output.parse({
        attached: await browserPresenter.attachSessionBrowser(input.sessionId, caller.windowId)
      })
    }),
    routeEntry(browserUpdateCurrentWindowBoundsRoute, async (rawInput, context) => {
      const input = browserUpdateCurrentWindowBoundsRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      if (caller.windowId == null) {
        return browserUpdateCurrentWindowBoundsRoute.output.parse({ updated: false })
      }
      await browserPresenter.updateSessionBrowserBounds(
        input.sessionId,
        caller.windowId,
        input.bounds,
        input.visible
      )
      return browserUpdateCurrentWindowBoundsRoute.output.parse({ updated: true })
    }),
    routeEntry(browserDetachRoute, async (rawInput) => {
      const input = browserDetachRoute.input.parse(rawInput)
      await browserPresenter.detachSessionBrowser(input.sessionId)
      return browserDetachRoute.output.parse({ detached: true })
    }),
    routeEntry(browserSetPreviewModeRoute, async (rawInput, context) => {
      const input = browserSetPreviewModeRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      return browserSetPreviewModeRoute.output.parse(
        await browserPresenter.setPreviewMode(
          input.sessionId,
          input.mode,
          caller.windowId ?? undefined,
          input.runId
        )
      )
    }),
    routeEntry(browserDismissPreviewRoute, async (rawInput) => {
      const input = browserDismissPreviewRoute.input.parse(rawInput)
      return browserDismissPreviewRoute.output.parse({
        dismissed: browserPresenter.dismissPreview(input.sessionId, input.runId)
      })
    }),
    routeEntry(computerUseSetPreviewModeRoute, async (rawInput, context) => {
      const input = computerUseSetPreviewModeRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      if (
        caller.windowId == null ||
        (input.mode !== 'stopped' &&
          deps.desktopSessionBinding.getActiveId(caller.webContentsId) !== input.sessionId)
      ) {
        return computerUseSetPreviewModeRoute.output.parse({
          updated: false,
          surface: 'none'
        })
      }
      return computerUseSetPreviewModeRoute.output.parse(
        await computerUsePreviewPresenter.setPreviewMode(
          input.sessionId,
          input.mode,
          caller.windowId
        )
      )
    }),
    routeEntry(computerUseDismissPreviewRoute, async (rawInput, context) => {
      const input = computerUseDismissPreviewRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      const active =
        deps.desktopSessionBinding.getActiveId(caller.webContentsId) === input.sessionId
      return computerUseDismissPreviewRoute.output.parse({
        dismissed:
          active && computerUsePreviewPresenter.dismissPreview(input.sessionId, input.runId)
      })
    }),
    routeEntry(browserDestroyRoute, async (rawInput) => {
      const input = browserDestroyRoute.input.parse(rawInput)
      await browserPresenter.destroySessionBrowser(input.sessionId)
      return browserDestroyRoute.output.parse({ destroyed: true })
    }),
    routeEntry(browserGoBackRoute, async (rawInput) => {
      const input = browserGoBackRoute.input.parse(rawInput)
      await browserPresenter.goBack(input.sessionId)
      return browserGoBackRoute.output.parse({ status: await readBrowserStatus(input.sessionId) })
    }),
    routeEntry(browserGoForwardRoute, async (rawInput) => {
      const input = browserGoForwardRoute.input.parse(rawInput)
      await browserPresenter.goForward(input.sessionId)
      return browserGoForwardRoute.output.parse({
        status: await readBrowserStatus(input.sessionId)
      })
    }),
    routeEntry(browserReloadRoute, async (rawInput) => {
      const input = browserReloadRoute.input.parse(rawInput)
      await browserPresenter.reload(input.sessionId)
      return browserReloadRoute.output.parse({ status: await readBrowserStatus(input.sessionId) })
    }),
    routeEntry(browserClearSandboxDataRoute, async (rawInput) => {
      browserClearSandboxDataRoute.input.parse(rawInput)
      await browserPresenter.clearSandboxData()
      return browserClearSandboxDataRoute.output.parse({ cleared: true })
    }),
    routeEntry(browserScanImportSourcesRoute, async (rawInput) => {
      browserScanImportSourcesRoute.input.parse(rawInput)
      return browserScanImportSourcesRoute.output.parse(await browserPresenter.scanImportSources())
    }),
    routeEntry(browserPreviewImportRoute, async (rawInput) => {
      const input = browserPreviewImportRoute.input.parse(rawInput)
      return browserPreviewImportRoute.output.parse(
        await browserPresenter.previewImport(input.profileId)
      )
    }),
    routeEntry(browserApplyImportRoute, async (rawInput) => {
      const input = browserApplyImportRoute.input.parse(rawInput)
      return browserApplyImportRoute.output.parse(await browserPresenter.applyImport(input.token))
    }),
    routeEntry(tabCaptureCurrentAreaRoute, async (rawInput, context) => {
      const input = tabCaptureCurrentAreaRoute.input.parse(rawInput)
      const caller = requireRendererCaller(context)
      return tabCaptureCurrentAreaRoute.output.parse({
        imageData: await tabPresenter.captureTabArea(caller.webContentsId, input.rect)
      })
    }),
    routeEntry(tabStitchImagesWithWatermarkRoute, async (rawInput) => {
      const input = tabStitchImagesWithWatermarkRoute.input.parse(rawInput)
      return tabStitchImagesWithWatermarkRoute.output.parse({
        imageData: await tabPresenter.stitchImagesWithWatermark(input.images, input.watermark)
      })
    }),
    routeEntry(dialogRespondRoute, async (rawInput) => {
      const input = dialogRespondRoute.input.parse(rawInput)
      await dialogService.handleDialogResponse(input)
      return dialogRespondRoute.output.parse({ handled: true })
    }),
    routeEntry(dialogErrorRoute, async (rawInput) => {
      const input = dialogErrorRoute.input.parse(rawInput)
      await dialogService.handleDialogError(input.id)
      return dialogErrorRoute.output.parse({ handled: true })
    }),
    routeEntry(systemOpenSettingsRoute, async (rawInput) => {
      const input = systemOpenSettingsRoute.input.parse(rawInput)
      const navigation =
        input.routeName || input.params || input.section
          ? {
              routeName: input.routeName ?? 'settings-common',
              params: input.params,
              section: input.section
            }
          : undefined
      return systemOpenSettingsRoute.output.parse({
        windowId: await windowPresenter.createSettingsWindow(navigation)
      })
    })
  ])
}

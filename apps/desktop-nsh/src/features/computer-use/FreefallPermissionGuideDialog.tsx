import { effect, openUrl, platform, signal, Text, token, View } from 'nsh'
import { Window } from 'nsh/desktop'
import {
  countGrantedFreefallPermissions,
  FREEFALL_PERMISSION_ORDER,
  getFirstMissingFreefallPermission,
  getFreefallPermissionState,
  parseFreefallPermissionsSnapshot,
  type FreefallPermissionKey,
  type FreefallPermissionsSnapshot,
  type FreefallPermissionState,
  type MacosAccessibilityTier
} from '@shared/freefallPermissions'
import { FREEFALL_PLUGIN_ID } from '@shared/types/plugin'
import { coreStatus, createPluginClient } from '../../api'
import { freefallGuideOpen } from '../../stores/uiLayoutStore'
import {
  Badge,
  Button,
  dismissToastsForWindow,
  Icon,
  InlineError,
  registerToastWindowOpenState,
  setActiveToastWindow,
  StatusPill,
  ToastViewport,
  tr,
  type IconName
} from '../../ui'

const FALLBACK_SETTINGS_URLS: Record<FreefallPermissionKey, string> = {
  screen_recording: 'x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture',
  accessibility: 'x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility',
  input_monitoring: 'x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent'
}

export function openFreefallPermissionGuide(): void {
  freefallGuideOpen.set(true)
  setActiveToastWindow('permission-guide')
  queueMicrotask(() => {
    try {
      Window.get('permission-guide')?.focus()
    } catch {
      // ignore in headless/test environments
    }
  })
}

export function FreefallPermissionGuideDialog() {
  registerToastWindowOpenState('permission-guide', () => freefallGuideOpen())

  let prevGuideOpen = freefallGuideOpen()
  effect(() => {
    const isOpen = freefallGuideOpen()
    if (isOpen === prevGuideOpen) return
    prevGuideOpen = isOpen
    queueMicrotask(() => {
      if (isOpen) {
        setActiveToastWindow('permission-guide')
      } else {
        dismissToastsForWindow('permission-guide')
      }
    })
  })
  const snapshot = signal<FreefallPermissionsSnapshot | null>(null)
  const checking = signal(false)
  const openingPermission = signal<FreefallPermissionKey | null>(null)
  const checkError = signal<string | null>(null)
  const feedbackMessage = signal<string | null>(null)

  const accessibilityTier = (): MacosAccessibilityTier => snapshot()?.accessibilityTier ?? 'legacy'

  const targetAppName = () => snapshot()?.hostAppName || 'DeepChat'

  const grantedCount = () => (snapshot() ? countGrantedFreefallPermissions(snapshot()!) : 0)
  const missingCount = () => Math.max(0, FREEFALL_PERMISSION_ORDER.length - grantedCount())
  const allGranted = () =>
    Boolean(snapshot()) && !snapshot()?.error && !checkError() && grantedCount() === 3

  const firstMissing = (): FreefallPermissionKey | null => {
    const snap = snapshot()
    if (!snap || snap.error) return null
    return getFirstMissingFreefallPermission(snap)
  }

  const verifyPermissions = async (fresh = true) => {
    if (checking()) return
    if (coreStatus().state !== 'ready') {
      snapshot.set(null)
      feedbackMessage.set(null)
      checkError.set(tr('settings.plugins.freefallPermissions.checkFailedBadge'))
      return
    }
    checking.set(true)
    checkError.set(null)
    feedbackMessage.set(null)
    try {
      const result = await createPluginClient().invokeAction({
        pluginId: FREEFALL_PLUGIN_ID,
        actionId: 'runtime.checkPermissions',
        ...(fresh ? { payload: { fresh: true } } : {})
      })
      const parsed = parseFreefallPermissionsSnapshot(result.data)
      if (parsed) {
        snapshot.set(parsed)
        if (parsed.error) {
          checkError.set(parsed.error)
        } else {
          const granted = countGrantedFreefallPermissions(parsed)
          const missing = Math.max(0, 3 - granted)
          feedbackMessage.set(
            missing === 0
              ? tr('settings.plugins.freefallPermissions.guide.feedbackAllReady')
              : tr('settings.plugins.freefallPermissions.progressBadge', { granted, missing })
          )
        }
      } else {
        const previous = snapshot()
        const errText = result.error || tr('settings.plugins.actionFailed')
        snapshot.set({
          platform: previous?.platform ?? 'darwin',
          macosVersion: previous?.macosVersion,
          accessibilityTier: previous?.accessibilityTier,
          hostAppName: previous?.hostAppName,
          hostAppPath: previous?.hostAppPath,
          helperAppPath: previous?.helperAppPath,
          accessibility: 'unknown',
          screenRecording: 'unknown',
          inputMonitoring: 'unknown',
          checkedAt: Date.now(),
          error: errText
        })
        checkError.set(errText)
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : tr('settings.plugins.actionFailed')
      const previous = snapshot()
      snapshot.set({
        platform: previous?.platform ?? 'darwin',
        macosVersion: previous?.macosVersion,
        accessibilityTier: previous?.accessibilityTier,
        hostAppName: previous?.hostAppName,
        hostAppPath: previous?.hostAppPath,
        helperAppPath: previous?.helperAppPath,
        accessibility: 'unknown',
        screenRecording: 'unknown',
        inputMonitoring: 'unknown',
        checkedAt: Date.now(),
        error: msg
      })
      checkError.set(msg)
    } finally {
      checking.set(false)
    }
  }

  const openSystemPermission = async (permission: FreefallPermissionKey) => {
    if (openingPermission()) return
    openingPermission.set(permission)
    checkError.set(null)
    try {
      if (coreStatus().state === 'ready') {
        const result = await createPluginClient().invokeAction({
          pluginId: FREEFALL_PLUGIN_ID,
          actionId: 'runtime.openPermissionGuide',
          payload: {
            permission,
            openFloatingGuide: false,
            requestSystemRegistration: true
          }
        })
        if (!result.ok) {
          throw new Error(result.error || tr('settings.plugins.actionFailed'))
        }
      } else {
        await openUrl(FALLBACK_SETTINGS_URLS[permission])
      }
    } catch (err) {
      // Fallback to direct macOS System Settings deep link if helper action failed
      void openUrl(FALLBACK_SETTINGS_URLS[permission]).catch(() => {})
      checkError.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    } finally {
      openingPermission.set(null)
    }
  }

  const revealHelper = async () => {
    if (coreStatus().state !== 'ready') return
    checkError.set(null)
    try {
      const result = await createPluginClient().invokeAction({
        pluginId: FREEFALL_PLUGIN_ID,
        actionId: 'runtime.revealHelper'
      })
      if (!result.ok) {
        throw new Error(result.error || tr('settings.plugins.actionFailed'))
      }
    } catch (err) {
      checkError.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    }
  }

  effect(() => {
    const isOpen = freefallGuideOpen()
    const ready = coreStatus().state === 'ready'
    if (isOpen && platform.os === 'macos') {
      void ready
      queueMicrotask(() => void verifyPermissions(false))
    }
  })

  const permissionName = (key: FreefallPermissionKey): string => {
    if (key === 'screen_recording') {
      return tr('settings.plugins.freefallPermissions.items.screenRecording.name')
    }
    if (key === 'input_monitoring') {
      return tr('settings.plugins.freefallPermissions.items.inputMonitoring.name')
    }
    return tr(
      `settings.plugins.freefallPermissions.items.accessibility.names.${accessibilityTier()}`
    )
  }

  const permissionPurpose = (key: FreefallPermissionKey): string => {
    if (key === 'screen_recording') {
      return tr('settings.plugins.freefallPermissions.items.screenRecording.purpose')
    }
    if (key === 'input_monitoring') {
      return accessibilityTier() === 'protectionOverride'
        ? tr('settings.plugins.freefallPermissions.items.inputMonitoring.purposeProtectionOverride')
        : tr('settings.plugins.freefallPermissions.items.inputMonitoring.purpose')
    }
    return tr('settings.plugins.freefallPermissions.items.accessibility.purpose')
  }

  const permissionIcon = (key: FreefallPermissionKey): IconName => {
    if (key === 'screen_recording') return 'monitor'
    if (key === 'accessibility') return 'shield-check'
    return 'keyboard'
  }

  const statePillStatus = (state: FreefallPermissionState) => {
    if (state === 'granted') return 'connected' as const
    if (state === 'missing') return 'warning' as const
    return 'idle' as const
  }

  const stateLabel = (state: FreefallPermissionState) => {
    if (checking() && !snapshot()) return tr('settings.plugins.freefallPermissions.states.checking')
    return tr(`settings.plugins.freefallPermissions.states.${state}`)
  }

  const hintText = () => {
    const params = { appName: targetAppName() }
    const tier = accessibilityTier()
    if (tier === 'protectionOverride') {
      return tr('settings.plugins.freefallPermissions.hintProtectionOverride', params)
    }
    if (tier === 'deviceControl') {
      return tr('settings.plugins.freefallPermissions.hintDeviceControl', params)
    }
    return tr('settings.plugins.freefallPermissions.hintLegacy', params)
  }

  if (platform.os !== 'macos') {
    return null
  }

  return (
    <Window
      id="permission-guide"
      title={tr('settings.plugins.freefallPermissions.guide.title')}
      kind="dialog"
      open={freefallGuideOpen()}
      defaultSize={{ width: 560, height: 480 }}
      onFocusChange={(e) => {
        if (e.focused) setActiveToastWindow('permission-guide')
      }}
      onOpenChange={(ev) => freefallGuideOpen.set(ev.open)}
    >
      <View class="flex-1 bg-background">
        <View testID="freefall-permission-guide" class="flex-1 p-5 justify-between gap-4">
          <View class="gap-1.5">
            <View class="flex-row items-center justify-between gap-2">
              <View class="flex-row items-center gap-2">
                <Text class="text-base font-semibold text-foreground">
                  {tr('settings.plugins.freefallPermissions.title')}
                </Text>
                <Badge label="macOS 14+" variant="info" />
              </View>
              <If when={allGranted()}>
                <Badge
                  label={tr('settings.plugins.freefallPermissions.allReadyBadge')}
                  variant="success"
                />
              </If>
              <If when={!allGranted() && Boolean(snapshot()) && !snapshot()?.error}>
                <Badge
                  label={tr('settings.plugins.freefallPermissions.progressBadge', {
                    granted: grantedCount(),
                    missing: missingCount()
                  })}
                  variant="warning"
                />
              </If>
            </View>
            <Text class="text-xs text-muted-foreground">{hintText()}</Text>
          </View>

          <View class="gap-2.5 flex-1">
            <If when={checkError()}>{(err) => <InlineError message={err()} />}</If>

            <Each of={[...FREEFALL_PERMISSION_ORDER]}>
              {(key, idx) => {
                const state = (): FreefallPermissionState => {
                  const snap = snapshot()
                  return snap ? getFreefallPermissionState(snap, key()) : 'unknown'
                }
                const isStep = () => firstMissing() === key()
                return (
                  <View
                    testID={`freefall-permission-row-${key()}`}
                    class="rounded-lg border border-border bg-card p-3 flex-row items-center justify-between gap-3"
                  >
                    <View class="flex-row items-start gap-2.5 flex-1 min-w-0">
                      <View class="h-8 w-8 rounded-lg bg-muted/60 items-center justify-center shrink-0">
                        <Icon
                          name={permissionIcon(key())}
                          size={15}
                          color={
                            state() === 'granted' ? token('success') : token('muted-foreground')
                          }
                        />
                      </View>
                      <View class="gap-0.5 flex-1 min-w-0">
                        <View class="flex-row items-center gap-1.5 flex-wrap">
                          <Text class="text-xs font-semibold text-foreground">
                            {permissionName(key())}
                          </Text>
                          <If when={isStep()}>
                            <Badge
                              label={tr('settings.plugins.freefallPermissions.stepTag', {
                                current: idx() + 1,
                                total: 3
                              })}
                              variant="info"
                            />
                          </If>
                          <StatusPill
                            status={statePillStatus(state())}
                            label={stateLabel(state())}
                          />
                        </View>
                        <Text class="text-xs text-muted-foreground">
                          {permissionPurpose(key())}
                        </Text>
                      </View>
                    </View>
                    <If when={state() === 'granted'}>
                      <Text class="text-xs text-muted-foreground shrink-0">
                        {tr('settings.plugins.freefallPermissions.noActionNeeded')}
                      </Text>
                    </If>
                    <If when={state() !== 'granted'}>
                      <Button
                        testID={`freefall-open-permission-${key()}`}
                        variant={isStep() ? 'primary' : 'outline'}
                        size="sm"
                        icon="external-link"
                        loading={openingPermission() === key()}
                        disabled={checking() || openingPermission() !== null}
                        label={tr('settings.plugins.freefallPermissions.openSettings')}
                        onPress={() => void openSystemPermission(key())}
                      />
                    </If>
                  </View>
                )
              }}
            </Each>

            <If when={feedbackMessage()}>
              {(msg) => (
                <Text testID="freefall-permission-feedback" class="text-xs text-muted-foreground">
                  {msg()}
                </Text>
              )}
            </If>
          </View>

          <View class="flex-row justify-between items-center gap-2">
            <View class="flex-row items-center gap-2">
              <Button
                testID="freefall-permissions-recheck"
                variant="secondary"
                size="sm"
                icon="refresh-cw"
                loading={checking()}
                label={
                  checking()
                    ? tr('settings.plugins.freefallPermissions.checkingButton')
                    : tr('settings.plugins.freefallPermissions.recheck')
                }
                onPress={() => void verifyPermissions(true)}
              />
              <If when={Boolean(snapshot()?.hostAppPath || snapshot()?.helperAppPath)}>
                <Button
                  testID="freefall-reveal-helper"
                  variant="ghost"
                  size="sm"
                  icon="folder"
                  label={tr('settings.plugins.freefallPermissions.revealInFinder')}
                  onPress={() => void revealHelper()}
                />
              </If>
            </View>
            <Button
              variant="primary"
              size="sm"
              label={tr('common.close')}
              onPress={() => freefallGuideOpen.set(false)}
            />
          </View>
        </View>
        <ToastViewport windowId="permission-guide" />
      </View>
    </Window>
  )
}

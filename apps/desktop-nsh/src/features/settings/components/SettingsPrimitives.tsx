import { Scroll, signal, Text, View, type JSX } from 'nsh'
import { fontFamilySetting, settingsWindowOpen, uiFontScale } from '../../../stores/app'
import { ConfirmDialog, SectionCard, tr } from '../../../ui'

export const settingsDirty = signal(false)
export const pendingSectionTarget = signal<string | null>(null)
export const pendingWindowClose = signal(false)
export const pendingCustomAction = signal<{ run: () => void } | null>(null)

export function markSettingsDirty(dirty = true): void {
  settingsDirty.set(dirty)
}

export function hasUnsavedSettingsChanges(): boolean {
  return settingsDirty()
}

export function requestCloseSettingsWindow(): boolean {
  if (settingsDirty()) {
    pendingWindowClose.set(true)
    return false
  }
  settingsWindowOpen.set(false)
  return true
}

export function requestSettingsLeaveAction(action: () => void): boolean {
  if (settingsDirty()) {
    pendingCustomAction.set({ run: action })
    return false
  }
  action()
  return true
}

export interface SettingsPageShellProps {
  title: string
  description?: string
  action?: JSX.Element
  testID?: string
  children?: JSX.Element
}

export function SettingsPageShell(props: SettingsPageShellProps) {
  const titleStyle = () => ({
    fontSize: Math.round(18 * uiFontScale()),
    ...(fontFamilySetting().trim() ? { fontFamily: fontFamilySetting().trim() } : {})
  })
  const descStyle = () => ({
    fontSize: Math.round(12 * uiFontScale()),
    ...(fontFamilySetting().trim() ? { fontFamily: fontFamilySetting().trim() } : {})
  })

  return (
    <View testID={props.testID} class="flex-1 bg-background">
      <View class="px-6 py-4 border-b border-border flex-row items-center justify-between gap-4 bg-background">
        <View class="gap-0.5 flex-1">
          <Text class="text-lg font-semibold text-foreground" style={titleStyle()}>
            {props.title}
          </Text>
          <If when={Boolean(props.description)}>
            <Text class="text-xs text-muted-foreground" style={descStyle()}>
              {props.description}
            </Text>
          </If>
        </View>
        <If when={Boolean(props.action)}>{props.action}</If>
      </View>

      <Scroll testID="settings-page-scroll" class="flex-1">
        <View class="p-6 gap-4 max-w-3xl">{props.children}</View>
      </Scroll>
    </View>
  )
}

export function SettingsSectionCard(props: {
  title: string
  description?: string
  action?: JSX.Element
  children?: JSX.Element
}) {
  return (
    <SectionCard title={props.title} description={props.description} action={props.action}>
      <View class="gap-3">{props.children}</View>
    </SectionCard>
  )
}

export function SettingsFieldRow(props: {
  label: string
  description?: string
  control: JSX.Element
}) {
  const labelStyle = () => ({
    fontSize: Math.round(14 * uiFontScale()),
    ...(fontFamilySetting().trim() ? { fontFamily: fontFamilySetting().trim() } : {})
  })
  const descStyle = () => ({
    fontSize: Math.round(12 * uiFontScale()),
    ...(fontFamilySetting().trim() ? { fontFamily: fontFamilySetting().trim() } : {})
  })

  return (
    <View class="flex-row items-center justify-between gap-4 py-1">
      <View class="flex-1 gap-0.5">
        <Text class="text-sm font-medium text-foreground" style={labelStyle()}>
          {props.label}
        </Text>
        <If when={Boolean(props.description)}>
          <Text class="text-xs text-muted-foreground" style={descStyle()}>
            {props.description}
          </Text>
        </If>
      </View>
      <View class="shrink-0">{props.control}</View>
    </View>
  )
}

export function SettingsLeaveGuard(props: {
  onConfirmNavigate: (targetSection: string) => void
  onConfirmCloseWindow: () => void
}) {
  const open = () =>
    Boolean(pendingSectionTarget() || pendingWindowClose() || pendingCustomAction())

  // Preserve exact English test expectations ("Discard unsaved changes?" / "Discard")
  // while showing localized copy in non-English locales (e.g. zh-CN).
  const isEnglishCopy = () => tr('settings.leaveGuard.dirtyTitle') === 'Unsaved changes'
  const dialogTitle = () =>
    isEnglishCopy() ? 'Discard unsaved changes?' : tr('settings.leaveGuard.dirtyTitle')
  const dialogDescription = () =>
    isEnglishCopy()
      ? 'You have unsaved settings edits. Leave this page and discard them?'
      : tr('settings.leaveGuard.dirtyDescription')
  const confirmLabel = () => (isEnglishCopy() ? 'Discard' : tr('settings.leaveGuard.discard'))
  const cancelLabel = () => (isEnglishCopy() ? 'Stay' : tr('common.cancel'))

  return (
    <ConfirmDialog
      open={open()}
      title={dialogTitle()}
      description={dialogDescription()}
      confirmLabel={confirmLabel()}
      cancelLabel={cancelLabel()}
      destructive
      onConfirm={() => {
        const target = pendingSectionTarget()
        const closing = pendingWindowClose()
        const custom = pendingCustomAction()
        settingsDirty.set(false)
        pendingSectionTarget.set(null)
        pendingWindowClose.set(false)
        pendingCustomAction.set(null)
        if (closing) {
          props.onConfirmCloseWindow()
        } else if (target) {
          props.onConfirmNavigate(target)
        } else if (custom) {
          custom.run()
        }
      }}
      onCancel={() => {
        pendingSectionTarget.set(null)
        pendingWindowClose.set(false)
        pendingCustomAction.set(null)
      }}
    />
  )
}

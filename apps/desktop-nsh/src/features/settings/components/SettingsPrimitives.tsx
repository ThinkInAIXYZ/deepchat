import { Scroll, signal, Text, View, type JSX } from 'nsh'
import { ConfirmDialog, SectionCard } from '../../../ui'

export const settingsDirty = signal(false)
export const pendingSectionTarget = signal<string | null>(null)
export const pendingWindowClose = signal(false)

export function markSettingsDirty(dirty = true): void {
  settingsDirty.set(dirty)
}

export interface SettingsPageShellProps {
  title: string
  description?: string
  action?: JSX.Element
  children?: JSX.Element
}

export function SettingsPageShell(props: SettingsPageShellProps) {
  return (
    <View class="flex-1 bg-background">
      <View class="px-6 py-4 border-b border-border flex-row items-center justify-between gap-4 bg-background">
        <View class="gap-0.5 flex-1">
          <Text class="text-lg font-semibold text-foreground">{props.title}</Text>
          <If when={Boolean(props.description)}>
            <Text class="text-xs text-muted-foreground">{props.description}</Text>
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
  return (
    <View class="flex-row items-center justify-between gap-4 py-1">
      <View class="flex-1 gap-0.5">
        <Text class="text-sm font-medium text-foreground">{props.label}</Text>
        <If when={Boolean(props.description)}>
          <Text class="text-xs text-muted-foreground">{props.description}</Text>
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
  const open = () => Boolean(pendingSectionTarget() || pendingWindowClose())

  return (
    <ConfirmDialog
      open={open()}
      title="Discard unsaved changes?"
      description="You have unsaved settings edits. Leave this page and discard them?"
      confirmLabel="Discard"
      cancelLabel="Stay"
      destructive
      onConfirm={() => {
        const target = pendingSectionTarget()
        const closing = pendingWindowClose()
        settingsDirty.set(false)
        pendingSectionTarget.set(null)
        pendingWindowClose.set(false)
        if (closing) {
          props.onConfirmCloseWindow()
        } else if (target) {
          props.onConfirmNavigate(target)
        }
      }}
      onCancel={() => {
        pendingSectionTarget.set(null)
        pendingWindowClose.set(false)
      }}
    />
  )
}

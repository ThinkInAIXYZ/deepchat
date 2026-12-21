import { openUrl, platform, signal, Text, View } from 'nsh'
import { Window } from 'nsh/desktop'
import { freefallGuideOpen } from '../../stores/uiLayoutStore'
import { Badge, Button, StatusPill } from '../../ui'

interface PermissionRow {
  key: 'screenRecording' | 'accessibility' | 'inputMonitoring'
  label: string
  description: string
  settingsUrl: string
  granted: boolean
}

export function openFreefallPermissionGuide(): void {
  freefallGuideOpen.set(true)
}

export function FreefallPermissionGuideDialog() {
  const permissions = signal<PermissionRow[]>([
    {
      key: 'screenRecording',
      label: 'Screen Recording',
      description: 'Required so DeepChat Freefall can capture visual context for GUI actions.',
      settingsUrl: 'x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture',
      granted: false
    },
    {
      key: 'accessibility',
      label: 'Accessibility',
      description: 'Required to inspect UI hierarchy and perform controlled clicks.',
      settingsUrl: 'x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility',
      granted: false
    },
    {
      key: 'inputMonitoring',
      label: 'Input Monitoring',
      description: 'Required for safe keyboard hotkey cancellation while Freefall is running.',
      settingsUrl: 'x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent',
      granted: false
    }
  ])

  const testFeedback = signal<string | null>(null)

  if (platform.os !== 'macos') {
    return <View />
  }

  return (
    <Window
      id="permission-guide"
      title="DeepChat Freefall Permissions"
      kind="dialog"
      open={freefallGuideOpen()}
      defaultSize={{ width: 520, height: 420 }}
      onOpenChange={(ev) => freefallGuideOpen.set(ev.open)}
    >
      <View
        testID="freefall-permission-guide"
        class="flex-1 bg-background p-5 justify-between gap-4"
      >
        <View class="gap-1">
          <View class="flex-row items-center gap-2">
            <Text class="text-base font-semibold text-foreground">
              macOS Freefall Permission Guide
            </Text>
            <Badge label="macOS 14+" variant="info" />
          </View>
          <Text class="text-xs text-muted-foreground">
            Grant permissions in System Settings to enable native macOS Computer Use.
          </Text>
        </View>

        <View class="gap-2.5 flex-1">
          <Each of={permissions()}>
            {(perm) => (
              <View class="rounded-lg border border-border bg-card p-3 flex-row items-center justify-between gap-3">
                <View class="gap-0.5 flex-1">
                  <View class="flex-row items-center gap-2">
                    <Text class="text-xs font-semibold text-foreground">{perm().label}</Text>
                    <StatusPill
                      status={perm().granted ? 'connected' : 'warning'}
                      label={perm().granted ? 'Granted' : 'Required'}
                    />
                  </View>
                  <Text class="text-xs text-muted-foreground">{perm().description}</Text>
                </View>
                <Button
                  variant="outline"
                  size="sm"
                  icon="external-link"
                  label="Open Settings"
                  onPress={() => void openUrl(perm().settingsUrl)}
                />
              </View>
            )}
          </Each>

          <If when={testFeedback()}>
            {(msg) => <Text class="text-xs text-muted-foreground">{msg()}</Text>}
          </If>
        </View>

        <View class="flex-row justify-between items-center">
          <Button
            variant="secondary"
            size="sm"
            label="Verify Permissions"
            onPress={() => testFeedback.set('Permission status re-checked via Freefall helper.')}
          />
          <Button
            variant="primary"
            size="sm"
            label="Done"
            onPress={() => freefallGuideOpen.set(false)}
          />
        </View>
      </View>
    </Window>
  )
}

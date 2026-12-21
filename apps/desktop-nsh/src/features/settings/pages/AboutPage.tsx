import { openUrl, platform, signal, Text, View, type JSX } from 'nsh'
import { coreStatus, createConfigClient } from '../../../api'
import { Badge, Button, Select } from '../../../ui'
import {
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

export const updaterCardSlot = signal<(() => JSX.Element) | null>(null)

export function AboutPage() {
  const channel = signal<'stable' | 'beta'>('beta')

  return (
    <SettingsPageShell
      title="About DeepChat"
      description="Native Shell (NSH) desktop edition powered by Headless Core."
    >
      <SettingsSectionCard title="Version & Runtime">
        <View class="flex-row items-center gap-2">
          <Badge label="DeepChat 1.2.1-beta.1" variant="info" />
          <Badge label={`OS: ${platform.os}`} variant="outline" />
          <Badge label={`Core: ${coreStatus().state}`} variant="secondary" />
        </View>
        <Text class="text-xs text-muted-foreground">
          UI rendered natively via NSH TSX + deepchat-native Rust extension. Zero bundled Chromium
          shell.
        </Text>
      </SettingsSectionCard>

      <SettingsSectionCard title="Updates">
        <SettingsFieldRow
          label="Release Channel"
          description="Choose between Stable releases and Beta previews."
          control={
            <View class="w-36">
              <Select
                value={channel()}
                items={[
                  { value: 'stable', title: 'Stable' },
                  { value: 'beta', title: 'Beta' }
                ]}
                onChange={(val) => {
                  const next = (val === 'stable' ? 'stable' : 'beta') as 'stable' | 'beta'
                  channel.set(next)
                  if (coreStatus().state === 'ready') {
                    void createConfigClient()
                      .setUpdateChannel(next)
                      .catch(() => {})
                  }
                }}
              />
            </View>
          }
        />

        <If when={updaterCardSlot()}>{(render) => render()()}</If>
        <If when={!updaterCardSlot()}>
          <View class="flex-row items-center gap-2">
            <Button
              variant="outline"
              size="sm"
              icon="external-link"
              label="Release Notes"
              onPress={() => void openUrl('https://github.com/ThinkInAIXYZ/deepchat/releases')}
            />
          </View>
        </If>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}

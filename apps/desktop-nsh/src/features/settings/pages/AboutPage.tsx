import { effect, openUrl, platform, signal, View, type JSX } from 'nsh'
import { coreStatus, createConfigClient } from '../../../api'
import { Badge, Button, Select, tr } from '../../../ui'
import {
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

export const updaterCardSlot = signal<(() => JSX.Element) | null>(null)

export function AboutPage() {
  const channel = signal<'stable' | 'beta'>('beta')

  effect(() => {
    if (coreStatus().state !== 'ready') return
    void createConfigClient()
      .getUpdateChannel()
      .then((val) => {
        if (val === 'stable' || val === 'beta') channel.set(val)
      })
      .catch(() => {})
  })

  return (
    <SettingsPageShell title={tr('settings.about.title')}>
      <SettingsSectionCard title="DeepChat">
        <View class="flex-row items-center gap-2">
          <Badge label="DeepChat 1.2.1-beta.1" variant="info" />
          <Badge label={platform.os} variant="outline" />
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard title="Updates">
        <SettingsFieldRow
          label="Release Channel"
          control={
            <View class="w-40">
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

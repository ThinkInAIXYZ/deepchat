import { effect, openUrl, platform, signal, Text, View, type JSX } from 'nsh'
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
  let hydrated = false

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => {
        void createConfigClient()
          .getUpdateChannel()
          .then((val) => {
            if (val === 'stable' || val === 'beta') channel.set(val)
          })
          .catch(() => {})
      })
    } else if (!ready) {
      hydrated = false
    }
  })

  return (
    <SettingsPageShell title={tr('settings.about.title')}>
      <SettingsSectionCard title={tr('about.title')} description={tr('about.description')}>
        <View class="flex-row items-center gap-2 flex-wrap">
          <Badge label={`${tr('settings.about.version')} 1.2.1-beta.1`} variant="info" />
          <Badge label={`${tr('about.deviceInfo.platform')}: ${platform.os}`} variant="outline" />
        </View>
        <View class="flex-row items-center gap-2 flex-wrap pt-1">
          <Button
            variant="outline"
            size="sm"
            icon="globe"
            label={tr('about.website')}
            onPress={() => void openUrl('https://deepchatai.cn')}
          />
          <Button
            variant="outline"
            size="sm"
            icon="external-link"
            label={tr('update.releaseNotes')}
            onPress={() => void openUrl('https://github.com/ThinkInAIXYZ/deepchat/releases')}
          />
          <Button
            variant="outline"
            size="sm"
            icon="message-square"
            label={tr('about.feedbackButton')}
            onPress={() => void openUrl('https://github.com/ThinkInAIXYZ/deepchat/issues')}
          />
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard title={tr('about.updateChannel')}>
        <SettingsFieldRow
          label={tr('about.updateChannel')}
          control={
            <View class="w-40">
              <Select
                value={channel()}
                items={[
                  { value: 'stable', title: tr('about.stableChannel') },
                  { value: 'beta', title: tr('about.betaChannel') }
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
          <Text class="text-xs text-muted-foreground">{tr('update.alreadyUpToDate')}</Text>
        </If>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}

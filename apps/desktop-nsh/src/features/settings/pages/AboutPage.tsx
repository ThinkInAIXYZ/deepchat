import { effect, openUrl, platform, signal, Text, View, type JSX } from 'nsh'
import { shellInfo } from 'nsh/updater'
import { coreStatus, createConfigClient, createDeviceClient, getHostArch } from '../../../api'
import { Badge, Button, Select, tr } from '../../../ui'
import {
  resolveDefaultUpdateChannel,
  resolveEffectiveUpdateChannel
} from '../../updater/UpdateManager'
import {
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

export const updaterCardSlot = signal<
  ((props: { channel: () => 'stable' | 'beta' }) => JSX.Element) | null
>(null)

function readInitialAppVersion(): string {
  try {
    const info = shellInfo()
    if (info.version) return info.version
  } catch {
    // ignore in non-packaged dev runs
  }
  return '—'
}

export function AboutPage() {
  const initialVersion = readInitialAppVersion()
  const channel = signal<'stable' | 'beta'>(resolveDefaultUpdateChannel(initialVersion))
  const appVersion = signal<string>(initialVersion)
  let hydrated = false
  let userSelectedChannel = false

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => {
        void resolveEffectiveUpdateChannel(initialVersion)
          .then((resolved) => {
            if (!userSelectedChannel) channel.set(resolved)
          })
          .catch(() => {})
        void createDeviceClient()
          .getAppVersion()
          .then((ver) => {
            if (ver && ver.trim()) appVersion.set(ver.trim())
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
          <Badge label={`${tr('settings.about.version')} ${appVersion()}`} variant="info" />
          <Badge
            label={`${tr('about.deviceInfo.platform')}: ${platform.os} (${getHostArch()})`}
            variant="outline"
          />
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
                testID="about-update-channel-select"
                value={channel()}
                items={[
                  { value: 'stable', title: tr('about.stableChannel') },
                  { value: 'beta', title: tr('about.betaChannel') }
                ]}
                onChange={(val) => {
                  const next = (val === 'stable' ? 'stable' : 'beta') as 'stable' | 'beta'
                  userSelectedChannel = true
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

        <If when={updaterCardSlot()}>{(render) => render()({ channel: () => channel() })}</If>
        <If when={!updaterCardSlot()}>
          <Text class="text-xs text-muted-foreground">{tr('about.checkUpdateButton')}</Text>
        </If>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}

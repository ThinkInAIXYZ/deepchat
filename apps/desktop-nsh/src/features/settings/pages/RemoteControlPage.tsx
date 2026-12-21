import { signal, Text, View } from 'nsh'
import { coreStatus, createRemoteControlClient } from '../../../api'
import { Badge, Button, pushToast, StatusPill } from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'

interface RemoteChannelSummary {
  id: 'feishu' | 'telegram' | 'weixin-ilink'
  name: string
  status: string
  pairCode?: string | null
}

export function RemoteControlPage() {
  const channels = signal<RemoteChannelSummary[]>([
    { id: 'feishu', name: 'Feishu / Lark Bot', status: 'idle', pairCode: null },
    { id: 'telegram', name: 'Telegram Bot', status: 'idle', pairCode: null },
    { id: 'weixin-ilink', name: 'Weixin iLink', status: 'idle', pairCode: null }
  ])

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const client = createRemoteControlClient()
      const list = await client.listRemoteChannels()
      if (list.length > 0) {
        channels.set(
          list.map((c) => ({
            id: c.id as RemoteChannelSummary['id'],
            name: c.id,
            status: 'idle',
            pairCode: null
          }))
        )
      }
    } catch {
      // ignore
    }
  }

  if (coreStatus().state === 'ready') {
    void refresh()
  }

  return (
    <SettingsPageShell
      title="Remote Channels"
      description="Pair Feishu/Lark, Telegram, or Weixin channels to control DeepChat sessions remotely."
      action={
        <Button
          variant="outline"
          size="sm"
          icon="refresh-cw"
          label="Refresh"
          onPress={() => void refresh()}
        />
      }
    >
      <SettingsSectionCard title="Configured Channels">
        <Each of={channels()}>
          {(ch) => (
            <View class="rounded-lg border border-border bg-background p-3 gap-2">
              <View class="flex-row items-center justify-between">
                <View class="flex-row items-center gap-2">
                  <Text class="text-sm font-medium text-foreground">{ch().name}</Text>
                  <StatusPill
                    status={ch().status === 'connected' ? 'connected' : 'idle'}
                    label={ch().status}
                  />
                </View>
                <View class="flex-row gap-1.5">
                  <If when={ch().id === 'telegram'}>
                    <Button
                      variant="outline"
                      size="sm"
                      label="Generate Pair Code"
                      onPress={() => {
                        if (coreStatus().state === 'ready') {
                          void createRemoteControlClient()
                            .createChannelPairCode('telegram')
                            .then((res) => {
                              channels.update((list) =>
                                list.map((item) =>
                                  item.id === 'telegram'
                                    ? { ...item, pairCode: res.code ?? null }
                                    : item
                                )
                              )
                              pushToast({ title: 'Pair code generated', tone: 'info' })
                            })
                        }
                      }}
                    />
                  </If>
                  <If when={ch().id === 'feishu'}>
                    <Button
                      variant="outline"
                      size="sm"
                      icon="external-link"
                      label="Start Feishu Auth"
                      onPress={() => {
                        if (coreStatus().state === 'ready') {
                          void createRemoteControlClient().startFeishuAuth({ brand: 'feishu' })
                        }
                      }}
                    />
                  </If>
                </View>
              </View>
              <If when={ch().pairCode}>
                {(code) => <Badge label={`Pair Code: ${code()}`} variant="info" />}
              </If>
            </View>
          )}
        </Each>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}

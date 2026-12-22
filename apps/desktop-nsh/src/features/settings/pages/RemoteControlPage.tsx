import { effect, signal, Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import type { PairableRemoteChannel, RemoteChannel } from '@shared/types/remote'
import { coreStatus, createRemoteControlClient } from '../../../api'
import { Badge, Button, Input, pushToast, Select, StatusPill, Switch, tr } from '../../../ui'
import {
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

const CHANNELS: Array<{ id: RemoteChannel; label: string; pairable: boolean }> = [
  { id: 'telegram', label: 'Telegram', pairable: true },
  { id: 'feishu', label: '飞书 / Lark', pairable: true },
  { id: 'qqbot', label: 'QQBot', pairable: false },
  { id: 'discord', label: 'Discord', pairable: true },
  { id: 'weixin-ilink', label: '微信 iLink', pairable: false }
]

export function RemoteControlPage() {
  const activeChannel = signal<RemoteChannel>('telegram')
  const channelEnabled = signal(false)
  const channelState = signal('stopped')
  const channelError = signal<string | null>(null)
  const pairCode = signal<string | null>(null)
  const bindingsCount = signal(0)
  const rawSettings = signal<Record<string, unknown>>({})

  // Channel-specific editable fields
  const botToken = signal('')
  const feishuBrand = signal<'feishu' | 'lark'>('feishu')
  const appId = signal('')
  const appSecret = signal('')
  const verificationToken = signal('')
  const encryptKey = signal('')
  const defaultWorkdir = signal('')
  const saving = signal(false)

  const loadChannel = async (ch: RemoteChannel) => {
    if (coreStatus().state !== 'ready') return
    try {
      const client = createRemoteControlClient()
      const [settings, status, bindings] = await Promise.all([
        client.getChannelSettings(ch).catch(() => null),
        client.getChannelStatus(ch).catch(() => null),
        client.getChannelBindings(ch).catch(() => [])
      ])
      if (activeChannel() !== ch) return

      const rec = (settings ?? {}) as unknown as Record<string, unknown>
      rawSettings.set(rec)
      channelEnabled.set(Boolean(rec.remoteEnabled ?? rec.enabled))
      botToken.set(typeof rec.botToken === 'string' ? rec.botToken : '')
      feishuBrand.set(rec.brand === 'lark' ? 'lark' : 'feishu')
      appId.set(typeof rec.appId === 'string' ? rec.appId : '')
      appSecret.set(
        typeof rec.appSecret === 'string'
          ? rec.appSecret
          : typeof rec.clientSecret === 'string'
            ? rec.clientSecret
            : ''
      )
      verificationToken.set(typeof rec.verificationToken === 'string' ? rec.verificationToken : '')
      encryptKey.set(typeof rec.encryptKey === 'string' ? rec.encryptKey : '')
      defaultWorkdir.set(typeof rec.defaultWorkdir === 'string' ? rec.defaultWorkdir : '')

      const st = (status ?? {}) as unknown as Record<string, unknown>
      channelState.set(typeof st.state === 'string' ? st.state : 'stopped')
      channelError.set(typeof st.lastError === 'string' ? st.lastError : null)
      bindingsCount.set(Array.isArray(bindings) ? bindings.length : 0)
      pairCode.set(null)
    } catch {
      // ignore
    }
  }

  effect(() => {
    const ch = activeChannel()
    if (coreStatus().state !== 'ready') return
    queueMicrotask(() => void loadChannel(ch))
  })

  const saveCurrentChannel = async () => {
    const ch = activeChannel()
    if (coreStatus().state !== 'ready') return
    saving.set(true)
    try {
      const next: Record<string, unknown> = {
        ...rawSettings(),
        remoteEnabled: channelEnabled(),
        defaultWorkdir: defaultWorkdir().trim() || undefined
      }
      if (ch === 'telegram' || ch === 'discord') {
        next.botToken = botToken().trim()
      } else if (ch === 'feishu') {
        next.brand = feishuBrand()
        next.appId = appId().trim()
        next.appSecret = appSecret().trim()
        next.verificationToken = verificationToken().trim()
        next.encryptKey = encryptKey().trim()
      } else if (ch === 'qqbot') {
        next.appId = appId().trim()
        next.clientSecret = appSecret().trim()
      }
      await createRemoteControlClient().saveChannelSettings(ch, next as never)
      pushToast({ title: tr('common.save'), tone: 'success', durationMs: 1800 })
      await loadChannel(ch)
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      saving.set(false)
    }
  }

  const currentMeta = () => CHANNELS.find((c) => c.id === activeChannel()) ?? CHANNELS[0]

  return (
    <SettingsPageShell
      title={tr('settings.remote.title')}
      description={tr('settings.remote.description')}
      action={
        <View class="flex-row items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label={tr('mcp.tools.refresh')}
            onPress={() => void loadChannel(activeChannel())}
          />
          <Button
            variant="primary"
            size="sm"
            icon="save"
            label={tr('common.save')}
            loading={saving()}
            onPress={() => void saveCurrentChannel()}
          />
        </View>
      }
    >
      <View class="flex-row items-center gap-1.5 flex-wrap">
        <Each of={CHANNELS}>
          {(ch) => (
            <BaseButton
              testID={`remote-tab-${ch().id}`}
              onPress={() => activeChannel.set(ch().id)}
              class={
                activeChannel() === ch().id
                  ? 'px-3 py-1.5 rounded-md bg-primary'
                  : 'px-3 py-1.5 rounded-md border border-border bg-card hover:bg-accent'
              }
            >
              <Text
                class={
                  activeChannel() === ch().id
                    ? 'text-xs font-medium text-primary-foreground'
                    : 'text-xs text-foreground'
                }
              >
                {ch().label}
              </Text>
            </BaseButton>
          )}
        </Each>
      </View>

      <SettingsSectionCard
        title={currentMeta().label}
        action={<Switch checked={channelEnabled()} onChange={(v) => channelEnabled.set(v)} />}
      >
        <View class="flex-row items-center gap-2 flex-wrap">
          <StatusPill
            status={
              channelState() === 'running' || channelState() === 'connected' ? 'connected' : 'idle'
            }
            label={channelState()}
          />
          <Badge label={`Bindings: ${bindingsCount()}`} variant="outline" />
          <If when={Boolean(pairCode())}>
            <Badge label={`Pair Code: ${pairCode()}`} variant="info" />
          </If>
        </View>

        <If when={Boolean(channelError())}>
          <Text class="text-xs text-destructive">{channelError()}</Text>
        </If>

        <If when={activeChannel() === 'telegram' || activeChannel() === 'discord'}>
          <Input
            label={tr('settings.remote.telegram.botToken')}
            masked
            value={botToken()}
            placeholder={tr('settings.remote.telegram.botTokenPlaceholder')}
            onChange={(v) => botToken.set(v)}
          />
        </If>

        <If when={activeChannel() === 'feishu'}>
          <Select
            label={tr('settings.remote.feishu.brand')}
            value={feishuBrand()}
            items={[
              { value: 'feishu', title: tr('settings.remote.feishu.brandFeishu') },
              { value: 'lark', title: tr('settings.remote.feishu.brandLark') }
            ]}
            onChange={(v) => {
              if (v === 'feishu' || v === 'lark') feishuBrand.set(v)
            }}
          />
          <View class="flex-row gap-3">
            <Input
              label={tr('settings.remote.feishu.appId')}
              value={appId()}
              placeholder={tr('settings.remote.feishu.appIdPlaceholder')}
              class="flex-1"
              onChange={(v) => appId.set(v)}
            />
            <Input
              label={tr('settings.remote.feishu.appSecret')}
              masked
              value={appSecret()}
              placeholder={tr('settings.remote.feishu.appSecretPlaceholder')}
              class="flex-1"
              onChange={(v) => appSecret.set(v)}
            />
          </View>
          <View class="flex-row gap-3">
            <Input
              label={tr('settings.remote.feishu.verificationToken')}
              masked
              value={verificationToken()}
              placeholder={tr('settings.remote.feishu.verificationTokenPlaceholder')}
              class="flex-1"
              onChange={(v) => verificationToken.set(v)}
            />
            <Input
              label={tr('settings.remote.feishu.encryptKey')}
              masked
              value={encryptKey()}
              placeholder={tr('settings.remote.feishu.encryptKeyPlaceholder')}
              class="flex-1"
              onChange={(v) => encryptKey.set(v)}
            />
          </View>
        </If>

        <If when={activeChannel() === 'qqbot'}>
          <View class="flex-row gap-3">
            <Input label="App ID" value={appId()} class="flex-1" onChange={(v) => appId.set(v)} />
            <Input
              label="Client Secret"
              masked
              value={appSecret()}
              class="flex-1"
              onChange={(v) => appSecret.set(v)}
            />
          </View>
        </If>

        <Input
          label={tr('chat.workspace.title')}
          value={defaultWorkdir()}
          placeholder="/path/to/workspace"
          onChange={(v) => defaultWorkdir.set(v)}
        />

        <SettingsFieldRow
          label={tr('settings.remote.title')}
          control={
            <View class="flex-row items-center gap-2 flex-wrap">
              <If when={currentMeta().pairable}>
                <Button
                  variant="outline"
                  size="sm"
                  icon="key"
                  label="/pair"
                  onPress={() => {
                    if (coreStatus().state !== 'ready') return
                    void createRemoteControlClient()
                      .createChannelPairCode(activeChannel() as PairableRemoteChannel)
                      .then((res) => {
                        pairCode.set(res.code ?? null)
                        pushToast({
                          title: `Pair Code: ${res.code ?? ''}`,
                          tone: 'info',
                          durationMs: 4000
                        })
                      })
                      .catch((err) =>
                        pushToast({
                          title: tr('common.error.operationFailed'),
                          description: err instanceof Error ? err.message : String(err),
                          tone: 'error'
                        })
                      )
                  }}
                />
              </If>
              <If when={activeChannel() === 'feishu'}>
                <Button
                  variant="outline"
                  size="sm"
                  icon="external-link"
                  label="OAuth"
                  onPress={() => {
                    if (coreStatus().state === 'ready') {
                      void createRemoteControlClient().startFeishuAuth({ brand: feishuBrand() })
                    }
                  }}
                />
              </If>
              <If when={activeChannel() === 'weixin-ilink'}>
                <Button
                  variant="outline"
                  size="sm"
                  icon="external-link"
                  label={tr('settings.mcp.enterpriseProfiles.signIn')}
                  onPress={() => {
                    if (coreStatus().state === 'ready') {
                      void createRemoteControlClient().startWeixinIlinkLogin({ force: false })
                    }
                  }}
                />
              </If>
            </View>
          }
        />
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}

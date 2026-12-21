import { Scroll, signal, Text, token, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { isActiveStreaming, stopActiveGeneration } from '../../stores/chatStreamStore'
import {
  enabledProviderGroups,
  maxTokensSetting,
  permissionMode,
  selectedModelId,
  selectedModelInfo,
  selectedProviderId,
  selectModel,
  systemPromptSetting,
  temperatureSetting,
  thinkingEffort
} from '../../stores/modelCatalogStore'
import { DropdownMenu, Icon, Input, Popover, Slider, TextArea, tr } from '../../ui'

export interface ComposerToolbarProps {
  canSend: boolean
  onAttachFile: () => void
  onSend: () => void
}

const EFFORT_OPTIONS: Array<{ value: 'off' | 'low' | 'medium' | 'high'; label: string }> = [
  { value: 'off', label: 'Off' },
  { value: 'low', label: 'Low' },
  { value: 'medium', label: 'Medium' },
  { value: 'high', label: 'High' }
]

export function ComposerToolbar(props: ComposerToolbarProps) {
  const modelPopoverOpen = signal(false)
  const modelSearch = signal('')
  const thinkPopoverOpen = signal(false)
  const configOpen = signal(false)

  const filteredGroups = () => {
    const q = modelSearch().trim().toLowerCase()
    const groups = enabledProviderGroups()
    if (!q) return groups
    return groups
      .map((g) => ({
        ...g,
        models: g.models.filter(
          (m) =>
            m.name.toLowerCase().includes(q) ||
            m.id.toLowerCase().includes(q) ||
            g.name.toLowerCase().includes(q)
        )
      }))
      .filter((g) => g.models.length > 0)
  }

  return (
    <View class="flex-row items-center justify-between gap-2 px-2.5 pb-2.5 pt-1">
      <View class="flex-row items-center gap-1 flex-1">
        <BaseButton
          testID="composer-attach-btn"
          accessibilityLabel={tr('chat.input.attach')}
          onPress={props.onAttachFile}
          class="h-7 w-7 rounded-md items-center justify-center hover:bg-accent"
        >
          <Icon name="plus" size={16} color={token('muted-foreground')} />
        </BaseButton>

        <Popover
          open={modelPopoverOpen()}
          placement="top"
          align="start"
          onOpenChange={(open) => {
            modelPopoverOpen.set(open)
            if (!open) modelSearch.set('')
          }}
          trigger={
            <BaseButton
              testID="composer-model-select"
              onPress={() => modelPopoverOpen.update((v) => !v)}
              class="h-7 px-2 rounded-md flex-row items-center gap-1.5 hover:bg-accent"
            >
              <Icon name="sparkles" size={13} color={token('muted-foreground')} />
              <Text
                class="text-xs font-medium text-muted-foreground truncate"
                style={{ maxWidth: 220 }}
              >
                {selectedModelInfo()?.name ?? tr('chat.modelPicker.empty')}
              </Text>
              <Icon name="chevron-down" size={12} color={token('muted-foreground')} />
            </BaseButton>
          }
        >
          <View class="w-72 gap-2">
            <Input
              value={modelSearch()}
              placeholder={tr('model.search.placeholder')}
              onChange={(v) => modelSearch.set(v)}
            />
            <Scroll style={{ maxHeight: 280 }}>
              <If when={filteredGroups().length === 0}>
                <View class="py-5 items-center">
                  <Text class="text-xs text-muted-foreground">{tr('chat.modelPicker.empty')}</Text>
                </View>
              </If>
              <Each of={filteredGroups()}>
                {(group) => (
                  <View class="mb-2 gap-0.5">
                    <Text class="px-2 py-1 text-xs font-medium text-muted-foreground">
                      {group().name}
                    </Text>
                    <Each of={group().models}>
                      {(model) => {
                        const isSelected = () =>
                          selectedProviderId() === group().id && selectedModelId() === model().id
                        return (
                          <BaseButton
                            onPress={() => {
                              selectModel(group().id, model().id, true)
                              modelPopoverOpen.set(false)
                              modelSearch.set('')
                            }}
                            class={
                              isSelected()
                                ? 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md bg-accent'
                                : 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md hover:bg-accent'
                            }
                          >
                            <Text class="text-xs font-medium text-popover-foreground flex-1 truncate">
                              {model().name}
                            </Text>
                            <If when={isSelected()}>
                              <Icon name="check" size={13} color={token('foreground')} />
                            </If>
                          </BaseButton>
                        )
                      }}
                    </Each>
                  </View>
                )}
              </Each>
            </Scroll>
          </View>
        </Popover>

        <Popover
          open={thinkPopoverOpen()}
          placement="top"
          align="start"
          onOpenChange={(open) => thinkPopoverOpen.set(open)}
          trigger={
            <BaseButton
              testID="composer-thinking-btn"
              accessibilityLabel="Reasoning effort"
              onPress={() => thinkPopoverOpen.update((v) => !v)}
              class={
                thinkingEffort() === 'off'
                  ? 'h-7 w-7 rounded-md items-center justify-center opacity-50 hover:bg-accent'
                  : 'h-7 w-7 rounded-md items-center justify-center hover:bg-accent'
              }
            >
              <Icon name="brain" size={15} color={token('muted-foreground')} />
            </BaseButton>
          }
        >
          <View class="w-40 gap-0.5">
            <Each of={EFFORT_OPTIONS}>
              {(opt) => (
                <BaseButton
                  onPress={() => {
                    thinkingEffort.set(opt().value)
                    thinkPopoverOpen.set(false)
                  }}
                  class={
                    thinkingEffort() === opt().value
                      ? 'w-full flex-row items-center justify-between px-2 py-1.5 rounded-md bg-accent'
                      : 'w-full flex-row items-center justify-between px-2 py-1.5 rounded-md hover:bg-accent'
                  }
                >
                  <Text class="text-xs text-popover-foreground">{opt().label}</Text>
                  <If when={thinkingEffort() === opt().value}>
                    <Icon name="check" size={13} color={token('foreground')} />
                  </If>
                </BaseButton>
              )}
            </Each>
          </View>
        </Popover>
      </View>

      <View class="flex-row items-center gap-1">
        <Popover
          open={configOpen()}
          placement="top"
          align="end"
          onOpenChange={(open) => configOpen.set(open)}
          trigger={
            <BaseButton
              testID="composer-config-btn"
              accessibilityLabel={tr('chat.advancedSettings.title')}
              onPress={() => configOpen.update((v) => !v)}
              class="h-7 w-7 rounded-md items-center justify-center hover:bg-accent"
            >
              <Icon name="sliders-horizontal" size={15} color={token('muted-foreground')} />
            </BaseButton>
          }
        >
          <View class="w-72 p-1 gap-3">
            <Text class="text-xs font-semibold text-popover-foreground">
              {tr('chat.advancedSettings.title')}
            </Text>
            <Slider
              label={tr('chat.advancedSettings.temperature')}
              showValue
              value={Math.round(temperatureSetting() * 100)}
              min={0}
              max={200}
              step={5}
              onChange={(v) => temperatureSetting.set(v / 100)}
            />
            <Slider
              label={tr('chat.advancedSettings.maxTokens')}
              showValue
              value={maxTokensSetting()}
              min={512}
              max={32768}
              step={512}
              onChange={(v) => maxTokensSetting.set(v)}
            />
            <TextArea
              label={tr('chat.advancedSettings.systemPrompt')}
              value={systemPromptSetting()}
              minHeight={64}
              onChange={(v) => systemPromptSetting.set(v)}
            />
          </View>
        </Popover>

        <DropdownMenu
          placement="top"
          align="end"
          items={[
            {
              id: 'full_access',
              label: tr('chat.permissionMode.fullAccess'),
              icon: permissionMode() === 'full_access' ? 'check' : 'shield-alert',
              onSelect: () => permissionMode.set('full_access')
            },
            {
              id: 'default',
              label: tr('chat.permissionMode.default'),
              icon: permissionMode() === 'default' ? 'check' : 'shield-check',
              onSelect: () => permissionMode.set('default')
            }
          ]}
          trigger={
            <BaseButton
              testID="composer-permission-btn"
              accessibilityLabel={
                permissionMode() === 'full_access'
                  ? tr('chat.permissionMode.fullAccess')
                  : tr('chat.permissionMode.default')
              }
              class="h-7 w-7 rounded-md items-center justify-center hover:bg-accent"
            >
              <Icon
                name={permissionMode() === 'full_access' ? 'shield-alert' : 'shield-check'}
                size={15}
                color={
                  permissionMode() === 'full_access' ? token('warning') : token('muted-foreground')
                }
              />
            </BaseButton>
          }
        />

        <If when={isActiveStreaming()}>
          <BaseButton
            testID="composer-stop-btn"
            accessibilityLabel={tr('chat.input.stop')}
            onPress={() => void stopActiveGeneration()}
            class="h-8 w-8 rounded-lg border border-border bg-background items-center justify-center hover:bg-accent"
          >
            <Icon name="square" size={14} color={token('destructive')} />
          </BaseButton>
        </If>
        <If when={!isActiveStreaming()}>
          <BaseButton
            testID="composer-send-btn"
            disabled={!props.canSend}
            accessibilityLabel={tr('chat.input.send')}
            onPress={() => {
              if (props.canSend) props.onSend()
            }}
            class={
              props.canSend
                ? 'h-8 w-8 rounded-lg bg-primary items-center justify-center hover:opacity-90'
                : 'h-8 w-8 rounded-lg bg-muted-foreground/45 items-center justify-center'
            }
          >
            <Icon name="arrow-up" size={16} color={token('primary-foreground')} />
          </BaseButton>
        </If>
      </View>
    </View>
  )
}

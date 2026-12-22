import { Scroll, signal, Text, token, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { coreStatus, createSessionClient } from '../../api'
import { isActiveStreaming, stopActiveGeneration } from '../../stores/chatStreamStore'
import {
  catalogLoaded,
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
import { activeSessionId, sessions } from '../../stores/sessionStore'
import {
  DropdownMenu,
  Icon,
  Input,
  Popover,
  ProviderIcon,
  Skeleton,
  Slider,
  TextArea,
  tr
} from '../../ui'

export interface ComposerToolbarProps {
  canSend: boolean
  onAttachFile: () => void
  onSend: () => void
}

const EFFORT_OPTIONS: Array<{
  value: 'off' | 'low' | 'medium' | 'high'
  labelKey: string
}> = [
  { value: 'off', labelKey: 'settings.model.modelConfig.reasoningEffort.options.none' },
  { value: 'low', labelKey: 'settings.model.modelConfig.reasoningEffort.options.low' },
  { value: 'medium', labelKey: 'settings.model.modelConfig.reasoningEffort.options.medium' },
  { value: 'high', labelKey: 'settings.model.modelConfig.reasoningEffort.options.high' }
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

  const handleSelectModel = (providerId: string, modelId: string) => {
    selectModel(providerId, modelId, true)
    modelPopoverOpen.set(false)
    modelSearch.set('')
    const sid = activeSessionId()
    if (sid) {
      sessions.update((list) => list.map((s) => (s.id === sid ? { ...s, providerId, modelId } : s)))
      if (coreStatus().state === 'ready') {
        void createSessionClient()
          .setSessionModel(sid, providerId, modelId)
          .catch(() => {})
      }
    }
  }

  const handleSelectEffort = (value: 'off' | 'low' | 'medium' | 'high') => {
    thinkingEffort.set(value)
    thinkPopoverOpen.set(false)
    const sid = activeSessionId()
    if (sid && coreStatus().state === 'ready') {
      void createSessionClient()
        .updateSessionGenerationSettings(sid, {
          reasoningEffort: value === 'off' ? 'none' : value
        })
        .catch(() => {})
    }
  }

  const handleSelectPermissionMode = (mode: 'full_access' | 'default') => {
    permissionMode.set(mode)
    const sid = activeSessionId()
    if (sid && coreStatus().state === 'ready') {
      void createSessionClient()
        .setPermissionMode(sid, mode)
        .catch(() => {})
    }
  }

  const modelTriggerLabel = () => {
    if (!catalogLoaded()) return tr('common.loading')
    return selectedModelInfo()?.name ?? tr('chat.modelPicker.empty')
  }

  return (
    <View class="flex-row items-center justify-between gap-2 px-2.5 pb-2.5 pt-1">
      <View class="flex-row items-center gap-1 flex-1">
        <BaseButton
          testID="composer-attach-btn"
          accessibilityLabel={tr('chat.input.attach')}
          onPress={props.onAttachFile}
          class="h-7 w-7 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent"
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
            <View
              testID="composer-model-select"
              accessibilityLabel={modelTriggerLabel()}
              class="h-7 px-2 rounded-md flex-row items-center gap-1.5 transition-colors duration-150 hover:bg-accent"
            >
              <If when={!catalogLoaded()}>
                <View testID="composer-model-loading" class="flex-row items-center gap-1.5">
                  <Skeleton width={14} height={14} class="rounded-full" />
                  <Skeleton width={76} height={11} class="rounded-full" />
                </View>
              </If>
              <If when={catalogLoaded()}>
                <ProviderIcon
                  providerId={selectedProviderId()}
                  modelId={selectedModelId()}
                  size={14}
                />
                <Text
                  class="text-xs font-medium text-muted-foreground truncate"
                  style={{ maxWidth: 220 }}
                >
                  {selectedModelInfo()?.name ?? tr('chat.modelPicker.empty')}
                </Text>
              </If>
              <Icon name="chevron-down" size={12} color={token('muted-foreground')} />
            </View>
          }
        >
          <View testID="composer-model-popover" class="w-72 gap-2">
            <Input
              testID="composer-model-search"
              value={modelSearch()}
              placeholder={tr('model.search.placeholder')}
              onChange={(v) => modelSearch.set(v)}
            />
            <Scroll style={{ maxHeight: 280 }}>
              <If when={!catalogLoaded()}>
                <View class="py-2 px-2 gap-2">
                  <Skeleton width="42%" height={11} class="rounded-full" />
                  <Skeleton width="86%" height={24} class="rounded-md" />
                  <Skeleton width="74%" height={24} class="rounded-md" />
                  <Skeleton width="80%" height={24} class="rounded-md" />
                </View>
              </If>
              <If when={catalogLoaded() && filteredGroups().length === 0}>
                <View class="py-5 items-center">
                  <Text class="text-xs text-muted-foreground">{tr('chat.modelPicker.empty')}</Text>
                </View>
              </If>
              <Each of={filteredGroups()}>
                {(group) => (
                  <View class="mb-2 gap-0.5">
                    <View class="px-2 py-1 flex-row items-center gap-1.5">
                      <ProviderIcon providerId={group().id} size={13} />
                      <Text class="text-xs font-medium text-muted-foreground truncate flex-1">
                        {group().name}
                      </Text>
                    </View>
                    <Each of={group().models}>
                      {(model) => {
                        const isSelected = () =>
                          selectedProviderId() === group().id && selectedModelId() === model().id
                        return (
                          <BaseButton
                            testID={`model-option-${group().id}-${model().id}`}
                            onPress={() => handleSelectModel(group().id, model().id)}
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
            <View
              testID="composer-thinking-btn"
              accessibilityLabel={tr('settings.model.modelConfig.reasoningEffort.label')}
              class={
                thinkingEffort() === 'off'
                  ? 'h-7 w-7 rounded-md items-center justify-center opacity-50 transition-colors duration-150 hover:bg-accent'
                  : 'h-7 w-7 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent'
              }
            >
              <Icon
                name="brain"
                size={15}
                color={thinkingEffort() === 'off' ? token('muted-foreground') : token('foreground')}
              />
            </View>
          }
        >
          <View testID="composer-thinking-popover" class="w-52 gap-1">
            <Text class="px-2 py-1 text-xs font-semibold text-muted-foreground">
              {tr('settings.model.modelConfig.reasoningEffort.label')}
            </Text>
            <Each of={EFFORT_OPTIONS}>
              {(opt) => (
                <BaseButton
                  testID={`thinking-option-${opt().value}`}
                  onPress={() => handleSelectEffort(opt().value)}
                  class={
                    thinkingEffort() === opt().value
                      ? 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md bg-accent'
                      : 'w-full flex-row items-center justify-between gap-2 px-2 py-1.5 rounded-md hover:bg-accent'
                  }
                >
                  <Text class="text-xs text-popover-foreground flex-1 truncate">
                    {tr(opt().labelKey)}
                  </Text>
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
            <View
              testID="composer-config-btn"
              accessibilityLabel={tr('chat.advancedSettings.title')}
              class="h-7 w-7 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent"
            >
              <Icon name="sliders-horizontal" size={15} color={token('muted-foreground')} />
            </View>
          }
        >
          <View testID="composer-config-popover" class="w-72 p-1 gap-3">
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
              onChange={(v) => {
                const next = v / 100
                temperatureSetting.set(next)
                const sid = activeSessionId()
                if (sid && coreStatus().state === 'ready') {
                  void createSessionClient()
                    .updateSessionGenerationSettings(sid, { temperature: next })
                    .catch(() => {})
                }
              }}
            />
            <Slider
              label={tr('chat.advancedSettings.maxTokens')}
              showValue
              value={maxTokensSetting()}
              min={512}
              max={32768}
              step={512}
              onChange={(v) => {
                maxTokensSetting.set(v)
                const sid = activeSessionId()
                if (sid && coreStatus().state === 'ready') {
                  void createSessionClient()
                    .updateSessionGenerationSettings(sid, { maxTokens: v })
                    .catch(() => {})
                }
              }}
            />
            <TextArea
              label={tr('chat.advancedSettings.systemPrompt')}
              value={systemPromptSetting()}
              minHeight={64}
              onChange={(v) => {
                systemPromptSetting.set(v)
                const sid = activeSessionId()
                if (sid && coreStatus().state === 'ready') {
                  void createSessionClient()
                    .updateSessionGenerationSettings(sid, { systemPrompt: v })
                    .catch(() => {})
                }
              }}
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
              onSelect: () => handleSelectPermissionMode('full_access')
            },
            {
              id: 'default',
              label: tr('chat.permissionMode.default'),
              icon: permissionMode() === 'default' ? 'check' : 'shield-check',
              onSelect: () => handleSelectPermissionMode('default')
            }
          ]}
          trigger={
            <View
              testID="composer-permission-btn"
              accessibilityLabel={
                permissionMode() === 'full_access'
                  ? tr('chat.permissionMode.fullAccess')
                  : tr('chat.permissionMode.default')
              }
              class="h-7 w-7 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent"
            >
              <Icon
                name={permissionMode() === 'full_access' ? 'shield-alert' : 'shield-check'}
                size={15}
                color={
                  permissionMode() === 'full_access' ? token('warning') : token('muted-foreground')
                }
              />
            </View>
          }
        />

        <If when={isActiveStreaming()}>
          <BaseButton
            testID="composer-stop-btn"
            accessibilityLabel={tr('chat.input.stop')}
            onPress={() => void stopActiveGeneration()}
            class="h-8 w-8 rounded-lg border border-border bg-background items-center justify-center transition-colors duration-150 hover:bg-accent"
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
                ? 'h-8 w-8 rounded-lg bg-primary items-center justify-center transition-colors duration-150 hover:opacity-90'
                : 'h-8 w-8 rounded-lg bg-muted-foreground/45 items-center justify-center transition-colors duration-150'
            }
          >
            <Icon name="arrow-up" size={16} color={token('primary-foreground')} />
          </BaseButton>
        </If>
      </View>
    </View>
  )
}

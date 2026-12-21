import { signal, Text, View } from 'nsh'
import {
  availableModels,
  maxTokensSetting,
  selectedModelId,
  selectedModelInfo,
  selectedProviderId,
  selectModel,
  systemPromptSetting,
  temperatureSetting,
  thinkingEffort
} from '../../stores/modelCatalogStore'
import { isActiveStreaming, stopActiveGeneration } from '../../stores/chatStreamStore'
import { Button, Popover, Select, Slider, TextArea } from '../../ui'

export interface ComposerToolbarProps {
  canSend: boolean
  onAttachFile: () => void
  onSend: () => void
}

export function ComposerToolbar(props: ComposerToolbarProps) {
  const configOpen = signal(false)
  const modelItems = () =>
    availableModels().map((m) => ({
      value: `${m.providerId}::${m.id}`,
      title: `${m.name} (${m.providerId})`
    }))

  return (
    <View class="flex-row items-center justify-between gap-2 px-3 pb-2.5 pt-1">
      <View class="flex-row items-center gap-1.5 flex-1">
        <Button
          testID="composer-attach-btn"
          variant="ghost"
          size="icon"
          icon="paperclip"
          accessibilityLabel="Attach file"
          onPress={props.onAttachFile}
        />

        <View class="w-48">
          <Select
            testID="composer-model-select"
            items={modelItems()}
            value={`${selectedProviderId()}::${selectedModelId()}`}
            placeholder={selectedModelInfo()?.name ?? 'Select model'}
            onChange={(val) => {
              if (!val) return
              const [pid, mid] = val.split('::')
              if (pid && mid) {
                selectModel(pid, mid)
              }
            }}
          />
        </View>

        <Button
          variant={thinkingEffort() === 'off' ? 'ghost' : 'secondary'}
          size="sm"
          icon="brain"
          label={`Think: ${thinkingEffort()}`}
          onPress={() => {
            const order: Array<'off' | 'low' | 'medium' | 'high'> = ['off', 'low', 'medium', 'high']
            const idx = order.indexOf(thinkingEffort())
            thinkingEffort.set(order[(idx + 1) % order.length])
          }}
        />

        <Popover
          open={configOpen()}
          placement="top"
          align="start"
          onOpenChange={(open) => configOpen.set(open)}
          trigger={
            <Button
              testID="composer-config-btn"
              variant="ghost"
              size="icon"
              icon="sliders"
              accessibilityLabel="Chat parameters"
              onPress={() => configOpen.update((v) => !v)}
            />
          }
        >
          <View class="w-72 p-2 gap-3">
            <Text class="text-xs font-semibold text-popover-foreground">Session Parameters</Text>
            <Slider
              label="Temperature"
              showValue
              value={Math.round(temperatureSetting() * 100)}
              min={0}
              max={200}
              step={5}
              onChange={(v) => temperatureSetting.set(v / 100)}
            />
            <Slider
              label="Max Tokens"
              showValue
              value={maxTokensSetting()}
              min={512}
              max={32768}
              step={512}
              onChange={(v) => maxTokensSetting.set(v)}
            />
            <TextArea
              label="System Prompt"
              value={systemPromptSetting()}
              placeholder="Optional instructions for this session..."
              minHeight={64}
              onChange={(v) => systemPromptSetting.set(v)}
            />
          </View>
        </Popover>
      </View>

      <View class="flex-row items-center gap-1.5">
        <If when={isActiveStreaming()}>
          <Button
            testID="composer-stop-btn"
            variant="destructive"
            size="sm"
            icon="square"
            label="Stop"
            onPress={() => {
              void stopActiveGeneration()
            }}
          />
        </If>
        <If when={!isActiveStreaming()}>
          <Button
            testID="composer-send-btn"
            variant="primary"
            size="sm"
            icon="send"
            label="Send"
            disabled={!props.canSend}
            onPress={props.onSend}
          />
        </If>
      </View>
    </View>
  )
}

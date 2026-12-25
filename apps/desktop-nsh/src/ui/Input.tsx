import { signal, Text, View, type StyleProp, type ViewStyle } from 'nsh'
import { Button as BaseButton, Input as BaseInput } from 'nsh/base'
import { Icon } from './Icon'

export interface InputProps {
  value?: string
  defaultValue?: string
  placeholder?: string
  label?: string
  description?: string
  error?: string | null
  masked?: boolean
  readonly?: boolean
  autoFocus?: boolean
  maxLength?: number
  testID?: string
  class?: string
  style?: StyleProp<ViewStyle>
  onChange?: (value: string) => void
  onSubmit?: (text: string) => void
}

export function Input(props: InputProps) {
  const revealed = signal(false)

  return (
    <View class={`gap-1 ${props.class ?? ''}`} style={props.style}>
      <If when={Boolean(props.label)}>
        <Text class="text-xs font-medium text-foreground">{props.label}</Text>
      </If>
      <View
        class={`flex-row items-center rounded-md border bg-background px-2.5 h-8 ${
          props.error ? 'border-destructive' : 'border-border'
        }`}
      >
        <BaseInput
          value={props.value}
          defaultValue={props.defaultValue}
          placeholder={props.placeholder}
          masked={Boolean(props.masked && !revealed())}
          autoCorrect={false}
          autoCapitalize="none"
          readonly={props.readonly}
          autoFocus={props.autoFocus}
          maxLength={props.maxLength}
          testID={props.testID}
          class="flex-1 text-sm text-foreground"
          onChange={(e) => props.onChange?.(e.value)}
          onSubmit={(e) => props.onSubmit?.(e.text)}
        />
        <If when={Boolean(props.masked)}>
          <BaseButton
            accessibilityLabel={revealed() ? 'Hide value' : 'Show value'}
            onPress={() => revealed.update((v) => !v)}
            class="ml-1.5 p-1 rounded hover:bg-accent"
          >
            <Icon name={revealed() ? 'eye-off' : 'eye'} size={14} />
          </BaseButton>
        </If>
      </View>
      <If when={Boolean(props.error)}>
        <Text class="text-xs text-destructive">{props.error}</Text>
      </If>
      <If when={!props.error && Boolean(props.description)}>
        <Text class="text-xs text-muted-foreground">{props.description}</Text>
      </If>
    </View>
  )
}

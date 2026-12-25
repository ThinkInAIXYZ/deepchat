import { Text, View, type StyleProp, type ViewStyle } from 'nsh'
import { Input as BaseInput } from 'nsh/base'

export interface TextAreaProps {
  value?: string
  defaultValue?: string
  placeholder?: string
  label?: string
  error?: string | null
  readonly?: boolean
  minHeight?: number
  maxLength?: number
  testID?: string
  class?: string
  style?: StyleProp<ViewStyle>
  onChange?: (value: string) => void
}

export function TextArea(props: TextAreaProps) {
  return (
    <View class={`gap-1 ${props.class ?? ''}`} style={props.style}>
      <If when={Boolean(props.label)}>
        <Text class="text-xs font-medium text-foreground">{props.label}</Text>
      </If>
      <View
        class={`rounded-md border bg-background p-2 ${
          props.error ? 'border-destructive' : 'border-border'
        }`}
        style={{ minHeight: props.minHeight ?? 88 }}
      >
        <BaseInput
          multiline
          autoCorrect={false}
          autoCapitalize="none"
          value={props.value}
          defaultValue={props.defaultValue}
          placeholder={props.placeholder}
          readonly={props.readonly}
          maxLength={props.maxLength}
          testID={props.testID}
          class="flex-1 text-sm text-foreground"
          onChange={(e) => props.onChange?.(e.value)}
        />
      </View>
      <If when={Boolean(props.error)}>
        <Text class="text-xs text-destructive">{props.error}</Text>
      </If>
    </View>
  )
}

import { Text, View, type StyleProp, type ViewStyle } from 'nsh'
import { Radio as BaseRadio, RadioGroup as BaseRadioGroup } from 'nsh/base'

export interface RadioOption {
  value: string
  label: string
  description?: string
  disabled?: boolean
}

export interface RadioGroupProps {
  options: RadioOption[]
  value: string
  axis?: 'horizontal' | 'vertical'
  accessibilityLabel?: string
  class?: string
  style?: StyleProp<ViewStyle>
  onChange?: (value: string) => void
}

export function RadioGroup(props: RadioGroupProps) {
  return (
    <BaseRadioGroup
      axis={props.axis ?? 'vertical'}
      accessibilityLabel={props.accessibilityLabel}
      class={`${props.axis === 'horizontal' ? 'flex-row gap-4' : 'gap-2'} ${props.class ?? ''}`}
      style={props.style}
    >
      <Each of={props.options}>
        {(option) => (
          <View class="flex-row items-center gap-2">
            <BaseRadio
              checked={props.value === option().value}
              disabled={option().disabled}
              accessibilityLabel={option().label}
              class="w-4 h-4 rounded-full border border-input items-center justify-center checked:border-primary"
              onChange={(e) => {
                if (e.checked) {
                  props.onChange?.(option().value)
                }
              }}
            >
              <If when={() => props.value === option().value}>
                <View class="w-2 h-2 rounded-full bg-primary" />
              </If>
            </BaseRadio>
            <View class="gap-0.5">
              <Text class="text-sm text-foreground">{option().label}</Text>
              <If when={() => Boolean(option().description)}>
                <Text class="text-xs text-muted-foreground">{option().description}</Text>
              </If>
            </View>
          </View>
        )}
      </Each>
    </BaseRadioGroup>
  )
}

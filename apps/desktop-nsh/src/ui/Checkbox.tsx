import { Text, token, View, type StyleProp, type ViewStyle } from 'nsh'
import { Checkbox as BaseCheckbox } from 'nsh/base'
import { Icon } from './Icon'

export interface CheckboxProps {
  checked: boolean
  indeterminate?: boolean
  disabled?: boolean
  label?: string
  testID?: string
  class?: string
  style?: StyleProp<ViewStyle>
  onChange?: (checked: boolean) => void
}

export function Checkbox(props: CheckboxProps) {
  return (
    <View class={`flex-row items-center gap-2 ${props.class ?? ''}`} style={props.style}>
      <BaseCheckbox
        checked={props.checked}
        indeterminate={props.indeterminate}
        disabled={props.disabled}
        accessibilityLabel={props.label}
        testID={props.testID}
        class="w-4 h-4 rounded border border-input bg-background checked:bg-primary checked:border-primary items-center justify-center disabled:opacity-45"
        indicator={
          <Icon
            name={props.indeterminate ? 'minus' : 'check'}
            size={12}
            color={token('primary-foreground')}
          />
        }
        onChange={(e) => props.onChange?.(e.checked)}
      />
      <If when={() => Boolean(props.label)}>
        <Text class="text-sm text-foreground">{props.label}</Text>
      </If>
    </View>
  )
}

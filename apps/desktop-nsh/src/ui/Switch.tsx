import { type StyleProp, type ViewStyle } from 'nsh'
import { Switch as BaseSwitch } from 'nsh/base'

export interface SwitchProps {
  checked: boolean
  disabled?: boolean
  accessibilityLabel?: string
  testID?: string
  class?: string
  style?: StyleProp<ViewStyle>
  onChange?: (checked: boolean) => void
}

export function Switch(props: SwitchProps) {
  return (
    <BaseSwitch
      checked={props.checked}
      disabled={props.disabled}
      accessibilityLabel={props.accessibilityLabel}
      testID={props.testID}
      class={`w-9 h-5 rounded-full p-0.5 bg-muted checked:bg-primary disabled:opacity-45 ${props.class ?? ''}`}
      thumbClass="w-4 h-4 rounded-full bg-background"
      style={props.style}
      onChange={(e) => props.onChange?.(e.checked)}
    />
  )
}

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
      class={`disabled:opacity-45 ${props.class ?? ''}`}
      trackClass="w-9 h-5 rounded-full flex-row items-center px-0.5 border border-input/70 bg-border checked:bg-primary checked:border-transparent transition-colors duration-150 ease-out"
      thumbClass="w-3.5 h-3.5 rounded-full bg-white checked:bg-primary-foreground translate-x-0 checked:translate-x-4 transition-transform duration-150 ease-out"
      style={props.style}
      onChange={(e) => props.onChange?.(e.checked)}
    />
  )
}

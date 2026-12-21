import { Text, View } from 'nsh'
import { Switch } from './Switch'

export interface ToggleRowProps {
  label: string
  description?: string
  checked: boolean
  disabled?: boolean
  testID?: string
  onChange: (checked: boolean) => void
}

export function ToggleRow(props: ToggleRowProps) {
  return (
    <View class="flex-row items-center justify-between gap-4 py-1.5">
      <View class="flex-1 gap-0.5">
        <Text class="text-sm font-medium text-foreground">{props.label}</Text>
        <If when={() => Boolean(props.description)}>
          <Text class="text-xs text-muted-foreground">{props.description}</Text>
        </If>
      </View>
      <Switch
        checked={props.checked}
        disabled={props.disabled}
        accessibilityLabel={props.label}
        testID={props.testID}
        onChange={props.onChange}
      />
    </View>
  )
}

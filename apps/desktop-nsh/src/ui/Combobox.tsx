import { Text, View, type StyleProp, type ViewStyle } from 'nsh'
import { Combobox as BaseCombobox, type SelectItem } from 'nsh/base'

export interface ComboboxProps {
  items: SelectItem[]
  value?: string[] | null
  defaultValue?: string[]
  multiple?: boolean
  placeholder?: string
  label?: string
  disabled?: boolean
  testID?: string
  class?: string
  style?: StyleProp<ViewStyle>
  onChange?: (values: string[]) => void
}

export function Combobox(props: ComboboxProps) {
  return (
    <View class={`gap-1 ${props.class ?? ''}`} style={props.style}>
      <If when={Boolean(props.label)}>
        <Text class="text-xs font-medium text-foreground">{props.label}</Text>
      </If>
      <BaseCombobox
        items={props.items}
        value={props.value}
        defaultValue={props.defaultValue}
        multiple={props.multiple}
        placeholder={props.placeholder ?? 'Search...'}
        disabled={props.disabled}
        testID={props.testID}
        class="min-h-8 px-2.5 rounded-md border border-border bg-background text-sm text-foreground"
        popupClass="rounded-lg border border-border bg-popover p-1"
        itemClass="px-2.5 py-1.5 rounded text-sm text-popover-foreground hover:bg-accent focus:bg-accent selected:bg-accent"
        onChange={(e) => props.onChange?.(e.value)}
      />
    </View>
  )
}

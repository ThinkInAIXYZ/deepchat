import { Text, View, type StyleProp, type ViewStyle } from 'nsh'
import { Select as BaseSelect, type SelectItem } from 'nsh/base'

export type { SelectItem }

export interface SelectProps {
  items: SelectItem[]
  value?: string | null
  defaultValue?: string | null
  placeholder?: string
  label?: string
  disabled?: boolean
  searchable?: boolean
  testID?: string
  class?: string
  style?: StyleProp<ViewStyle>
  onChange?: (value: string | null) => void
}

export function Select(props: SelectProps) {
  return (
    <View class={`gap-1 ${props.class ?? ''}`} style={props.style}>
      <If when={() => Boolean(props.label)}>
        <Text class="text-xs font-medium text-foreground">{props.label}</Text>
      </If>
      <BaseSelect
        items={props.items}
        value={props.value}
        defaultValue={props.defaultValue}
        placeholder={props.placeholder ?? 'Select...'}
        disabled={props.disabled}
        searchable={props.searchable}
        testID={props.testID}
        class="h-8 px-2.5 rounded-md border border-border bg-background text-sm text-foreground flex-row items-center justify-between"
        popupClass="rounded-lg border border-border bg-popover p-1"
        itemClass="px-2.5 py-1.5 rounded text-sm text-popover-foreground hover:bg-accent"
        onChange={(e) => props.onChange?.(e.value)}
      />
    </View>
  )
}

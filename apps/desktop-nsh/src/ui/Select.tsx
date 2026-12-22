import { Text, token, View, type StyleProp, type ViewStyle } from 'nsh'
import { Select as BaseSelect, type SelectEntry, type SelectItem } from 'nsh/base'
import { Icon } from './Icon'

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
  const selectedItem = () => {
    const val = props.value ?? props.defaultValue
    if (val == null) return undefined
    return props.items.find((item) => item.value === val)
  }

  const displayLabel = () => selectedItem()?.title ?? props.placeholder ?? 'Select...'
  const isPlaceholder = () => !selectedItem()

  return (
    <View class={`gap-1 ${props.class ?? ''}`} style={props.style}>
      <If when={Boolean(props.label)}>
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
        popupClass="min-w-44 rounded-lg border border-border bg-popover p-1 transition-[opacity,transform] duration-150 ease-out"
        popupStartingClass="opacity-0 scale-95"
        popupEndingClass="opacity-0 scale-95"
        listClass="max-h-64"
        itemClass="flex-row items-center justify-between gap-2 px-2.5 py-1.5 rounded-md text-sm text-popover-foreground transition-colors duration-150 hover:bg-accent focus:bg-accent selected:bg-accent"
        trigger={
          <View class="h-8 w-full px-2.5 rounded-md border border-border bg-background flex-row items-center justify-between gap-2 hover:bg-accent/40">
            <Text
              class={
                isPlaceholder()
                  ? 'text-sm text-muted-foreground flex-1 truncate'
                  : 'text-sm text-foreground flex-1 truncate'
              }
            >
              {displayLabel()}
            </Text>
            <Icon name="chevron-down" size={13} color={token('muted-foreground')} />
          </View>
        }
        renderItem={(entry: SelectEntry) => (
          <View class="flex-row items-center justify-between gap-2 flex-1">
            <Text class="text-sm text-popover-foreground flex-1 truncate">{entry.title}</Text>
            <If when={props.value === entry.value}>
              <Icon name="check" size={13} color={token('foreground')} />
            </If>
          </View>
        )}
        onChange={(e) => props.onChange?.(e.value)}
      />
    </View>
  )
}

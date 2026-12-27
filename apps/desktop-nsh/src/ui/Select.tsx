import { Scroll, signal, Text, token, View, type StyleProp, type ViewStyle } from 'nsh'
import { Button as BaseButton, type SelectItem } from 'nsh/base'
import { Icon } from './Icon'
import { tr } from './i18n'
import { Input } from './Input'
import { Popover } from './Popover'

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
  const open = signal(false)
  const searchQuery = signal('')
  const triggerWidth = signal(176)
  const ownValue = signal<string | null>(props.defaultValue ?? null)

  const currentValue = () => (props.value !== undefined ? (props.value ?? null) : ownValue())

  const selectedItem = () => {
    const val = currentValue()
    if (val == null) return undefined
    return props.items.find((item) => item.value === val)
  }

  const filteredItems = () => {
    const q = searchQuery().trim().toLowerCase()
    if (!props.searchable || !q) return props.items
    return props.items.filter(
      (item) => item.title.toLowerCase().includes(q) || item.value.toLowerCase().includes(q)
    )
  }

  const displayLabel = () => selectedItem()?.title ?? props.placeholder ?? 'Select...'
  const isPlaceholder = () => !selectedItem()
  const popupTestID = () => (props.testID ? `${props.testID}-popup` : 'select-dropdown-popup')
  const listTestID = () => (props.testID ? `${props.testID}-list` : 'select-dropdown-scroll')
  const searchTestID = () => (props.testID ? `${props.testID}-search` : 'select-dropdown-search')

  const handleSelect = (item: SelectItem) => {
    if (item.disabled) return
    if (props.value === undefined) {
      ownValue.set(item.value)
    }
    open.set(false)
    searchQuery.set('')
    props.onChange?.(item.value)
  }

  return (
    <View class={`gap-1 ${props.class ?? ''}`} style={props.style}>
      <If when={Boolean(props.label)}>
        <Text class="text-xs font-medium text-foreground">{props.label}</Text>
      </If>
      <Popover
        open={open()}
        disabled={props.disabled}
        placement="bottom"
        align="start"
        offset={4}
        margin={8}
        triggerClass="w-full"
        triggerRole="combobox"
        triggerAccessibilityLabel={props.label ?? displayLabel()}
        popupTestID={popupTestID()}
        popupClass="p-1"
        popupStyle={{
          minWidth: Math.max(176, triggerWidth()),
          maxWidth: Math.max(320, triggerWidth() + 80)
        }}
        onTriggerLayout={(ev) => {
          const w = Math.round(ev.bounds.size.width)
          if (w > 0 && w !== triggerWidth()) {
            triggerWidth.set(w)
          }
        }}
        onOpenChange={(next) => {
          if (props.disabled) return
          open.set(next)
          if (!next) {
            searchQuery.set('')
          }
        }}
        trigger={
          <View
            testID={props.testID}
            class={
              props.disabled
                ? 'h-8 w-full px-2.5 rounded-md border border-border bg-background flex-row items-center justify-between gap-2 opacity-50'
                : 'h-8 w-full px-2.5 rounded-md border border-border bg-background flex-row items-center justify-between gap-2 hover:bg-accent/40'
            }
          >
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
      >
        <View class="gap-1">
          <If when={Boolean(props.searchable)}>
            <Input
              testID={searchTestID()}
              value={searchQuery()}
              placeholder={tr('chat.sidebar.searchCommand')}
              onChange={(v) => searchQuery.set(v)}
            />
          </If>
          <Scroll testID={listTestID()} role="listbox" style={{ maxHeight: 256 }}>
            <View class="gap-0.5">
              <If when={filteredItems().length === 0}>
                <View class="px-2.5 py-3 items-center">
                  <Text class="text-xs text-muted-foreground">{tr('common.noContent')}</Text>
                </View>
              </If>
              <Each of={filteredItems()} key={(item) => item.value}>
                {(item, index) => {
                  const showGroup = () => {
                    const group = item().group
                    if (!group) return false
                    const idx = index()
                    if (idx === 0) return true
                    return filteredItems()[idx - 1]?.group !== group
                  }
                  const isSelected = () => currentValue() === item().value
                  return (
                    <View class="gap-0.5">
                      <If when={showGroup()}>
                        <Text class="px-2.5 pt-1.5 pb-0.5 text-xs font-medium text-muted-foreground">
                          {item().group ?? ''}
                        </Text>
                      </If>
                      <BaseButton
                        testID={props.testID ? `${props.testID}-option-${item().value}` : undefined}
                        role="option"
                        disabled={item().disabled}
                        selected={isSelected()}
                        onPress={() => handleSelect(item())}
                        class={
                          isSelected()
                            ? 'w-full flex-row items-center justify-between gap-2 px-2.5 py-1.5 rounded-md bg-accent disabled:opacity-45'
                            : 'w-full flex-row items-center justify-between gap-2 px-2.5 py-1.5 rounded-md hover:bg-accent focus:bg-accent disabled:opacity-45'
                        }
                      >
                        <Text class="text-sm text-popover-foreground flex-1 truncate">
                          {item().title}
                        </Text>
                        <If when={isSelected()}>
                          <Icon name="check" size={13} color={token('foreground')} />
                        </If>
                      </BaseButton>
                    </View>
                  )
                }}
              </Each>
            </View>
          </Scroll>
        </View>
      </Popover>
    </View>
  )
}

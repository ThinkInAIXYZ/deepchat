import {
  Scroll,
  signal,
  Text,
  token,
  View,
  type InputRef,
  type StyleProp,
  type ViewRef,
  type ViewStyle
} from 'nsh'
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
  const activeValue = signal<string | null>(null)
  const optionRefs = new Map<string, ViewRef>()
  let searchRef: InputRef | null = null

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

  const effectiveHighlightedValue = () => {
    const items = filteredItems()
    const active = activeValue()
    if (active != null && items.some((item) => item.value === active && !item.disabled)) {
      return active
    }
    const sel = currentValue()
    if (sel != null && items.some((item) => item.value === sel && !item.disabled)) {
      return sel
    }
    return null
  }

  const moveHighlight = (direction: 'next' | 'prev' | 'first' | 'last') => {
    const enabled = filteredItems().filter((item) => !item.disabled)
    if (enabled.length === 0) return
    let target: SelectItem
    if (direction === 'first') {
      target = enabled[0]
    } else if (direction === 'last') {
      target = enabled[enabled.length - 1]
    } else {
      const current = effectiveHighlightedValue()
      const idx = current != null ? enabled.findIndex((item) => item.value === current) : -1
      const delta = direction === 'next' ? 1 : -1
      const nextIdx =
        idx < 0
          ? direction === 'next'
            ? 0
            : enabled.length - 1
          : (idx + delta + enabled.length) % enabled.length
      target = enabled[nextIdx]
    }
    activeValue.set(target.value)
    const ref = optionRefs.get(target.value)
    ref?.reveal({ vertical: 'nearest', animated: false })
    ref?.focus()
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
    activeValue.set(null)
    optionRefs.clear()
    searchRef = null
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
          activeValue.set(null)
          if (!next) {
            optionRefs.clear()
            searchQuery.set('')
            searchRef = null
          }
          open.set(next)
        }}
        onOpen={() => {
          const sel = currentValue()
          const selRef = sel != null ? optionRefs.get(sel) : undefined
          selRef?.reveal({ vertical: 'nearest', animated: false })
          if (props.searchable && searchRef) {
            searchRef.focus()
          } else if (
            selRef &&
            filteredItems().some((item) => item.value === sel && !item.disabled)
          ) {
            selRef.focus()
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
        <View
          class="gap-1"
          onKeyDown={(ev) => {
            if (ev.key === 'ArrowDown') {
              moveHighlight('next')
            } else if (ev.key === 'ArrowUp') {
              moveHighlight('prev')
            } else if (!props.searchable && ev.key === 'Home') {
              moveHighlight('first')
            } else if (!props.searchable && ev.key === 'End') {
              moveHighlight('last')
            }
          }}
        >
          <If when={Boolean(props.searchable)}>
            <Input
              testID={searchTestID()}
              inputRef={(r) => {
                searchRef = r
              }}
              value={searchQuery()}
              placeholder={tr('chat.sidebar.searchCommand')}
              onChange={(v) => {
                searchQuery.set(v)
                activeValue.set(null)
              }}
            />
          </If>
          <Scroll testID={listTestID()} role="listbox" style={{ maxHeight: 256 }}>
            <View class="gap-0.5" onMouseLeave={() => activeValue.set(null)}>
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
                  const isHighlighted = () => effectiveHighlightedValue() === item().value
                  return (
                    <View class="gap-0.5">
                      <If when={showGroup()}>
                        <Text class="px-2.5 pt-1.5 pb-0.5 text-xs font-medium text-muted-foreground">
                          {item().group ?? ''}
                        </Text>
                      </If>
                      <BaseButton
                        ref={(r) => {
                          optionRefs.set(item().value, r)
                        }}
                        testID={props.testID ? `${props.testID}-option-${item().value}` : undefined}
                        role="option"
                        disabled={item().disabled}
                        selected={isSelected()}
                        onMouseEnter={() => {
                          if (!item().disabled) {
                            activeValue.set(item().value)
                          }
                        }}
                        onPress={() => handleSelect(item())}
                        class={
                          isHighlighted()
                            ? 'w-full flex-row items-center justify-between gap-2 px-2.5 py-1.5 rounded-md bg-accent disabled:opacity-45'
                            : 'w-full flex-row items-center justify-between gap-2 px-2.5 py-1.5 rounded-md hover:bg-accent focus-visible:bg-accent disabled:opacity-45'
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

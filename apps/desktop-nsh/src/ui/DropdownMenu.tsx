import { Image, signal, Text, token, View, type ImageAsset, type JSX, type ViewRef } from 'nsh'
import { Button as BaseButton, type Align, type Placement } from 'nsh/base'
import { Icon, type IconName } from './Icon'
import { Popover } from './Popover'

export interface DropdownItem {
  id: string
  label: string
  icon?: IconName
  /** Optional tint color for the leading icon (matches trigger accent/status colors). */
  iconColor?: string
  /** Optional leading image asset (e.g. brand mark) rendered instead of an icon. */
  image?: string | ImageAsset
  /** Marks this option as the currently selected choice. */
  selected?: boolean
  /** Optional macOS SF Symbol name for native menus. */
  symbol?: string
  /** Optional keyboard shortcut hint (e.g. 'mod+n'). */
  shortcut?: string
  destructive?: boolean
  disabled?: boolean
  separatorBefore?: boolean
  onSelect: () => void
}

export interface DropdownMenuProps {
  trigger: JSX.Element
  items: DropdownItem[]
  placement?: Placement
  align?: Align
  popupTestID?: string
  itemTestIDPrefix?: string
}

export function DropdownMenu(props: DropdownMenuProps) {
  const open = signal(false)
  const activeId = signal<string | null>(null)
  const itemRefs = new Map<string, ViewRef>()

  const selectedItemId = () =>
    props.items.find((item) => item.selected && !item.disabled)?.id ?? null

  const effectiveHighlightedId = () => {
    const active = activeId()
    if (active && props.items.some((item) => item.id === active && !item.disabled)) {
      return active
    }
    return selectedItemId()
  }

  const focusItem = (id: string) => {
    itemRefs.get(id)?.focus()
  }

  const moveHighlight = (direction: 'next' | 'prev' | 'first' | 'last') => {
    const enabled = props.items.filter((item) => !item.disabled)
    if (enabled.length === 0) return
    let target: DropdownItem
    if (direction === 'first') {
      target = enabled[0]
    } else if (direction === 'last') {
      target = enabled[enabled.length - 1]
    } else {
      const currentId = effectiveHighlightedId()
      const idx = currentId ? enabled.findIndex((item) => item.id === currentId) : -1
      const delta = direction === 'next' ? 1 : -1
      const nextIdx =
        idx < 0
          ? direction === 'next'
            ? 0
            : enabled.length - 1
          : (idx + delta + enabled.length) % enabled.length
      target = enabled[nextIdx]
    }
    activeId.set(target.id)
    focusItem(target.id)
  }

  return (
    <Popover
      open={open()}
      placement={props.placement ?? 'bottom'}
      align={props.align ?? 'end'}
      offset={4}
      margin={8}
      triggerRole="button"
      popupTestID={props.popupTestID}
      popupClass="min-w-44 p-1"
      onOpenChange={(next) => {
        activeId.set(null)
        if (!next) {
          itemRefs.clear()
        }
        open.set(next)
      }}
      onOpen={() => {
        const selectedId = selectedItemId()
        if (selectedId) {
          focusItem(selectedId)
        }
      }}
      trigger={props.trigger}
    >
      <View
        role="menu"
        class="gap-0.5"
        onMouseLeave={() => activeId.set(null)}
        onKeyDown={(ev) => {
          if (ev.key === 'ArrowDown') {
            moveHighlight('next')
          } else if (ev.key === 'ArrowUp') {
            moveHighlight('prev')
          } else if (ev.key === 'Home') {
            moveHighlight('first')
          } else if (ev.key === 'End') {
            moveHighlight('last')
          }
        }}
      >
        <Each of={props.items} key={(item) => item.id}>
          {(item) => {
            const isSelected = () => Boolean(item().selected)
            const isHighlighted = () => effectiveHighlightedId() === item().id
            return (
              <View>
                <If when={Boolean(item().separatorBefore)}>
                  <View class="my-1 h-px bg-border/70" />
                </If>
                <BaseButton
                  ref={(r) => {
                    itemRefs.set(item().id, r)
                  }}
                  testID={
                    props.itemTestIDPrefix ? `${props.itemTestIDPrefix}-${item().id}` : undefined
                  }
                  role="menuitem"
                  disabled={item().disabled}
                  selected={isSelected()}
                  onMouseEnter={() => {
                    if (!item().disabled) {
                      activeId.set(item().id)
                    }
                  }}
                  onPress={() => {
                    if (item().disabled) return
                    activeId.set(null)
                    itemRefs.clear()
                    open.set(false)
                    item().onSelect()
                  }}
                  class={
                    isHighlighted()
                      ? 'w-full flex-row items-center justify-between gap-2 rounded-md px-2.5 py-1.5 bg-accent disabled:opacity-45'
                      : 'w-full flex-row items-center justify-between gap-2 rounded-md px-2.5 py-1.5 hover:bg-accent focus-visible:bg-accent disabled:opacity-45'
                  }
                  style={{ borderCurve: 'continuous' }}
                >
                  <View class="flex-row items-center gap-2 flex-1 min-w-0">
                    <If when={item().image}>
                      {(img) => (
                        <Image
                          testID={
                            props.itemTestIDPrefix
                              ? `${props.itemTestIDPrefix}-${item().id}-image`
                              : undefined
                          }
                          src={img()}
                          style={{ width: 14, height: 14 }}
                          class="rounded-sm shrink-0"
                        />
                      )}
                    </If>
                    <If when={!item().image ? item().icon : undefined}>
                      {(iconName) => (
                        <Icon
                          testID={
                            props.itemTestIDPrefix
                              ? `${props.itemTestIDPrefix}-${item().id}-icon-${iconName()}`
                              : undefined
                          }
                          name={iconName()}
                          size={14}
                          color={
                            item().iconColor ??
                            (item().destructive
                              ? token('destructive')
                              : token('popover-foreground'))
                          }
                        />
                      )}
                    </If>
                    <Text
                      class={
                        item().destructive
                          ? 'text-sm text-destructive truncate'
                          : 'text-sm text-popover-foreground truncate'
                      }
                    >
                      {item().label}
                    </Text>
                  </View>
                  <If when={Boolean(item().shortcut) || isSelected()}>
                    <View class="flex-row items-center gap-1.5 shrink-0">
                      <If when={Boolean(item().shortcut)}>
                        <Text class="text-xs text-muted-foreground">{item().shortcut}</Text>
                      </If>
                      <If when={isSelected()}>
                        <Icon
                          testID={
                            props.itemTestIDPrefix
                              ? `${props.itemTestIDPrefix}-${item().id}-selected-check`
                              : undefined
                          }
                          name="check"
                          size={13}
                          color={token('foreground')}
                        />
                      </If>
                    </View>
                  </If>
                </BaseButton>
              </View>
            )
          }}
        </Each>
      </View>
    </Popover>
  )
}

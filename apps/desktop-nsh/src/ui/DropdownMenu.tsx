import { signal, Text, token, View, type JSX } from 'nsh'
import { Button as BaseButton, type Align, type Placement } from 'nsh/base'
import { Icon, type IconName } from './Icon'
import { Popover } from './Popover'

export interface DropdownItem {
  id: string
  label: string
  icon?: IconName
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
      onOpenChange={(next) => open.set(next)}
      trigger={props.trigger}
    >
      <View role="menu" class="gap-0.5">
        <Each of={props.items} key={(item) => item.id}>
          {(item) => (
            <View>
              <If when={Boolean(item().separatorBefore)}>
                <View class="my-1 h-px bg-border/70" />
              </If>
              <BaseButton
                testID={
                  props.itemTestIDPrefix ? `${props.itemTestIDPrefix}-${item().id}` : undefined
                }
                role="menuitem"
                disabled={item().disabled}
                onPress={() => {
                  if (item().disabled) return
                  open.set(false)
                  item().onSelect()
                }}
                class="w-full flex-row items-center justify-between gap-2 rounded-md px-2.5 py-1.5 hover:bg-accent focus:bg-accent disabled:opacity-45"
                style={{ borderCurve: 'continuous' }}
              >
                <View class="flex-row items-center gap-2">
                  <If when={Boolean(item().icon)}>
                    <Icon
                      name={item().icon!}
                      size={14}
                      color={
                        item().destructive ? token('destructive') : token('popover-foreground')
                      }
                    />
                  </If>
                  <Text
                    class={
                      item().destructive
                        ? 'text-sm text-destructive'
                        : 'text-sm text-popover-foreground'
                    }
                  >
                    {item().label}
                  </Text>
                </View>
                <If when={Boolean(item().shortcut)}>
                  <Text class="text-xs text-muted-foreground">{item().shortcut}</Text>
                </If>
              </BaseButton>
            </View>
          )}
        </Each>
      </View>
    </Popover>
  )
}

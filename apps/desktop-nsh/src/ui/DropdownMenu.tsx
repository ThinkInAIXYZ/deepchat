import { Text, token, View, type JSX } from 'nsh'
import {
  Menu as BaseMenu,
  MenuItem as BaseMenuItem,
  MenuSeparator as BaseMenuSeparator,
  type Align,
  type Placement
} from 'nsh/base'
import { Icon, type IconName } from './Icon'

export interface DropdownItem {
  id: string
  label: string
  icon?: IconName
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
}

export function DropdownMenu(props: DropdownMenuProps) {
  return (
    <BaseMenu
      placement={props.placement ?? 'bottom'}
      align={props.align ?? 'end'}
      popupClass="min-w-44 rounded-lg border border-border bg-popover p-1 transition-[opacity,transform] duration-150 ease-out"
      popupStartingClass="opacity-0 scale-95"
      popupEndingClass="opacity-0 scale-95"
      trigger={props.trigger}
    >
      <View class="gap-0.5">
        <Each of={props.items}>
          {(item) => (
            <View>
              <If when={Boolean(item().separatorBefore)}>
                <BaseMenuSeparator class="my-1 h-px bg-border" />
              </If>
              <BaseMenuItem
                disabled={item().disabled}
                destructive={item().destructive}
                onSelect={() => item().onSelect()}
                class="flex-row items-center gap-2 rounded px-2.5 py-1.5 hover:bg-accent disabled:opacity-45"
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
              </BaseMenuItem>
            </View>
          )}
        </Each>
      </View>
    </BaseMenu>
  )
}

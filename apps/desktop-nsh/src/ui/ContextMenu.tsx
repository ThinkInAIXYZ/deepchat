import { Text, token, View, type JSX } from 'nsh'
import {
  ContextMenu as BaseContextMenu,
  MenuItem as BaseMenuItem,
  MenuSeparator as BaseMenuSeparator
} from 'nsh/base'
import type { DropdownItem } from './DropdownMenu'
import { Icon } from './Icon'

export interface ContextMenuProps {
  items: DropdownItem[]
  disabled?: boolean
  children: JSX.Element
}

export function ContextMenu(props: ContextMenuProps) {
  return (
    <BaseContextMenu
      disabled={props.disabled}
      popupClass="min-w-44 rounded-lg border border-border bg-popover p-1"
      trigger={props.children}
    >
      <View class="gap-0.5">
        <Each of={props.items}>
          {(item) => (
            <View>
              <If when={() => Boolean(item().separatorBefore)}>
                <BaseMenuSeparator class="my-1 h-px bg-border" />
              </If>
              <BaseMenuItem
                disabled={item().disabled}
                destructive={item().destructive}
                onSelect={() => item().onSelect()}
                class="flex-row items-center gap-2 rounded px-2.5 py-1.5 hover:bg-accent disabled:opacity-45"
              >
                <View class="flex-row items-center gap-2">
                  <If when={() => Boolean(item().icon)}>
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
    </BaseContextMenu>
  )
}

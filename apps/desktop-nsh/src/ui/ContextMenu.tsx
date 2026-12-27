import { platform, signal, Text, token, View, type JSX, type Point } from 'nsh'
import {
  ContextMenu as BaseContextMenu,
  MenuItem as BaseMenuItem,
  MenuSeparator as BaseMenuSeparator
} from 'nsh/base'
import { isAvailable as desktopAvailable, Menu, type MenuItem as NativeMenuItem } from 'nsh/desktop'
import { offlinePreviewMode } from '../api'
import { nativeMaterialEnabled, nativePopoverGlassStyle, nativePopoverMacos } from '../stores/app'
import type { DropdownItem } from './DropdownMenu'
import { Icon } from './Icon'

export interface ContextMenuItem extends DropdownItem {
  /** Optional macOS SF Symbol name rendered in native NSMenu popups. */
  symbol?: string
  /** Optional keyboard shortcut (e.g. 'mod+backspace'). */
  shortcut?: string
}

export interface ContextMenuProps {
  items: ContextMenuItem[]
  disabled?: boolean
  children: JSX.Element
}

function isRealDesktopPlatform(): boolean {
  return (
    desktopAvailable &&
    (platform.os === 'macos' || platform.os === 'windows' || platform.os === 'linux')
  )
}

function mapToNativeMenuItems(items: ContextMenuItem[]): NativeMenuItem[] {
  const nativeItems: NativeMenuItem[] = []
  for (const item of items) {
    if (item.separatorBefore && nativeItems.length > 0) {
      nativeItems.push({ type: 'separator' })
    }
    nativeItems.push({
      label: item.label,
      symbol: item.symbol,
      shortcut: item.shortcut,
      disabled: item.disabled,
      destructive: item.destructive,
      onSelect: () => item.onSelect()
    })
  }
  return nativeItems
}

export function ContextMenu(props: ContextMenuProps) {
  const nativeFallback = signal(false)
  const fallbackOpen = signal(false)

  const shouldUseNativePopup = () =>
    !props.disabled && isRealDesktopPlatform() && !offlinePreviewMode() && !nativeFallback()

  const openNativePopup = async (at: Point) => {
    if (props.disabled) return
    try {
      await Menu.popup(mapToNativeMenuItems(props.items), at)
    } catch {
      nativeFallback.set(true)
      fallbackOpen.set(true)
    }
  }

  return (
    <>
      <If when={shouldUseNativePopup()}>
        <View
          onContextMenu={(ev) => {
            void openNativePopup(ev.pagePosition)
          }}
        >
          {props.children}
        </View>
      </If>
      <If when={!shouldUseNativePopup()}>
        <BaseContextMenu
          open={fallbackOpen() ? true : undefined}
          disabled={props.disabled}
          popupClass={
            nativeMaterialEnabled()
              ? 'min-w-44 rounded-xl border p-1 transition-[opacity,transform] duration-150 ease-out'
              : 'min-w-44 rounded-lg border border-border bg-popover p-1'
          }
          popupMacos={nativePopoverMacos()}
          popupStyle={nativePopoverGlassStyle(12)}
          popupStartingClass="opacity-0 scale-95"
          popupEndingClass="opacity-0 scale-95"
          onOpenChange={(ev) => {
            if (!ev.open && fallbackOpen()) fallbackOpen.set(false)
          }}
          trigger={props.children}
        >
          <View class="gap-0.5">
            <Each of={props.items}>
              {(item) => (
                <View>
                  <If when={Boolean(item().separatorBefore)}>
                    <BaseMenuSeparator class="my-1 h-px bg-border/70" />
                  </If>
                  <BaseMenuItem
                    disabled={item().disabled}
                    destructive={item().destructive}
                    onSelect={() => item().onSelect()}
                    class="flex-row items-center justify-between gap-2 rounded-md px-2.5 py-1.5 hover:bg-accent disabled:opacity-45"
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
                  </BaseMenuItem>
                </View>
              )}
            </Each>
          </View>
        </BaseContextMenu>
      </If>
    </>
  )
}

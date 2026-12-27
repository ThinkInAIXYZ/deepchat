import {
  effect,
  lifecycle,
  Overlay,
  signal,
  untracked,
  View,
  type AccessibilityRole,
  type AccessibilityState,
  type Bounds,
  type JSX,
  type Size,
  type StyleProp,
  type ViewRef,
  type ViewStyle
} from 'nsh'
import type { Align, Placement } from 'nsh/base'
import { currentWindow, windowState } from 'nsh/desktop'
import { nativeMaterialEnabled, nativePopoverGlassStyle, nativePopoverMacos } from '../stores/app'

export interface PopoverPositionEvent {
  placement: Placement
  bounds: Bounds
  available: Size
}

export interface PopoverProps {
  open?: boolean | null
  defaultOpen?: boolean
  placement?: Placement
  align?: Align
  offset?: number
  margin?: number
  disabled?: boolean
  closeOnEscape?: boolean
  closeOnPressOutside?: boolean
  triggerClass?: string
  triggerRole?: AccessibilityRole
  triggerAccessibilityLabel?: string
  triggerAccessibilityState?: AccessibilityState
  popupClass?: string
  popupStyle?: StyleProp<ViewStyle>
  popupTestID?: string
  trigger: JSX.Element
  onOpenChange?: (open: boolean) => void
  onOpen?: () => void
  onClose?: () => void
  onPosition?: (event: PopoverPositionEvent) => void
  onTriggerLayout?: (event: { bounds: Bounds }) => void
  children: JSX.Element
}

const DEFAULT_POPUP_CLASS = 'rounded-lg border border-border bg-popover p-2'
const GLASS_POPUP_CLASS = 'rounded-xl border p-2'

// `nsh-platform-macos` forwards global clicks in unrelated macOS apps as a
// `press_beyond` event with sentinel coordinates (-1e6, -1e6).
const BEYOND_ROOT_SENTINEL_THRESHOLD = -1e5

function isHostWindowFocused(hostWin: ReturnType<typeof currentWindow> | null): boolean {
  try {
    if (lifecycle() !== 'active') {
      return false
    }
  } catch {
    // Non-desktop or portable headless runner
  }
  try {
    const win = hostWin?.state() ?? currentWindow()?.state() ?? windowState()
    if (win && typeof win.focused === 'boolean') {
      return win.focused
    }
  } catch {
    // Non-desktop or portable headless runner
  }
  return true
}

export function Popover(props: PopoverProps) {
  const ownOpen = signal(Boolean(props.defaultOpen))
  let triggerRef: ViewRef | null = null
  const hostWin = (() => {
    try {
      return currentWindow()
    } catch {
      return null
    }
  })()

  const isControlled = () => props.open !== undefined && props.open !== null
  const isOpen = () => (isControlled() ? Boolean(props.open) : ownOpen())
  const baseClass = () => (nativeMaterialEnabled() ? GLASS_POPUP_CLASS : DEFAULT_POPUP_CLASS)

  let openedWhileFocused = false
  let wasOpen = false

  const setOpen = (next: boolean) => {
    if (next && props.disabled) return
    if (next === isOpen()) return
    if (next) {
      openedWhileFocused = untracked(() => isHostWindowFocused(hostWin))
    }
    if (!isControlled()) {
      ownOpen.set(next)
    }
    props.onOpenChange?.(next)
  }

  effect(() => {
    const openNow = isOpen()
    if (openNow === wasOpen) return
    wasOpen = openNow
    if (openNow) {
      openedWhileFocused = untracked(() => isHostWindowFocused(hostWin))
      queueMicrotask(() => {
        if (isOpen()) {
          props.onOpen?.()
        }
      })
    } else {
      openedWhileFocused = false
      props.onClose?.()
    }
  })

  return (
    <View class={props.triggerClass}>
      <View
        ref={(r) => {
          triggerRef = r
        }}
        class={props.triggerClass}
        disabled={props.disabled}
        role={props.triggerRole}
        accessibilityLabel={props.triggerAccessibilityLabel}
        accessibilityState={{
          ...props.triggerAccessibilityState,
          expanded: isOpen(),
          hasPopup: true,
          disabled: Boolean(props.disabled)
        }}
        onLayout={(ev) => props.onTriggerLayout?.(ev)}
        onPress={() => {
          if (props.disabled) return
          setOpen(!isOpen())
        }}
      >
        {props.trigger}
      </View>

      <If when={isOpen()}>
        <Overlay
          testID={props.popupTestID}
          anchor={triggerRef}
          placement={props.placement ?? 'bottom'}
          align={props.align ?? 'start'}
          offset={props.offset ?? 6}
          margin={props.margin ?? 8}
          class={props.popupClass ? `${baseClass()} ${props.popupClass}` : baseClass()}
          macos={nativePopoverMacos()}
          style={[nativePopoverGlassStyle(12), props.popupStyle]}
          onPosition={(ev) => props.onPosition?.(ev)}
          onCancel={() => {
            if (props.closeOnEscape === false) return
            setOpen(false)
          }}
          onPressOutside={(ev) => {
            if (props.closeOnPressOutside === false) return
            const pos = ev?.pagePosition
            const isBeyondRootSentinel =
              Boolean(pos) &&
              pos.x <= BEYOND_ROOT_SENTINEL_THRESHOLD &&
              pos.y <= BEYOND_ROOT_SENTINEL_THRESHOLD
            if (
              isBeyondRootSentinel &&
              !openedWhileFocused &&
              !untracked(() => isHostWindowFocused(hostWin))
            ) {
              return
            }
            setOpen(false)
          }}
        >
          <View
            onKeyDown={(ev) => {
              if (ev.key === 'Escape' && props.closeOnEscape !== false) {
                setOpen(false)
              }
            }}
          >
            {props.children}
          </View>
        </Overlay>
      </If>
    </View>
  )
}

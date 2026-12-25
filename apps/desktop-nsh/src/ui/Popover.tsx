import { View, type Bounds, type JSX, type Size, type StyleProp, type ViewStyle } from 'nsh'
import { Popover as BasePopover, type Align, type Placement } from 'nsh/base'

export interface PopoverPositionEvent {
  placement: Placement
  bounds: Bounds
  available: Size
}

export interface PopoverProps {
  open?: boolean | null
  placement?: Placement
  align?: Align
  offset?: number
  margin?: number
  popupClass?: string
  popupStyle?: StyleProp<ViewStyle>
  trigger: JSX.Element
  onOpenChange?: (open: boolean) => void
  onOpen?: () => void
  onPosition?: (event: PopoverPositionEvent) => void
  children: JSX.Element
}

const DEFAULT_POPUP_CLASS =
  'rounded-lg border border-border bg-popover p-2 transition-[opacity,transform] duration-150 ease-out'

export function Popover(props: PopoverProps) {
  return (
    <BasePopover
      open={props.open}
      placement={props.placement ?? 'bottom'}
      align={props.align ?? 'start'}
      offset={props.offset ?? 6}
      margin={props.margin ?? 8}
      popupClass={
        props.popupClass ? `${DEFAULT_POPUP_CLASS} ${props.popupClass}` : DEFAULT_POPUP_CLASS
      }
      popupStyle={props.popupStyle}
      popupStartingClass="opacity-0 scale-95"
      popupEndingClass="opacity-0 scale-95"
      trigger={props.trigger}
      onOpenChange={(e) => props.onOpenChange?.(e.open)}
      onOpen={() => props.onOpen?.()}
      onPosition={(e) => props.onPosition?.(e)}
    >
      <View>{props.children}</View>
    </BasePopover>
  )
}

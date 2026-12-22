import { View, type JSX } from 'nsh'
import { Popover as BasePopover, type Align, type Placement } from 'nsh/base'

export interface PopoverProps {
  open?: boolean | null
  placement?: Placement
  align?: Align
  offset?: number
  trigger: JSX.Element
  onOpenChange?: (open: boolean) => void
  children: JSX.Element
}

export function Popover(props: PopoverProps) {
  return (
    <BasePopover
      open={props.open}
      placement={props.placement ?? 'bottom'}
      align={props.align ?? 'start'}
      offset={props.offset ?? 6}
      popupClass="rounded-lg border border-border bg-popover p-2 transition-[opacity,transform] duration-150 ease-out"
      popupStartingClass="opacity-0 scale-95"
      popupEndingClass="opacity-0 scale-95"
      trigger={props.trigger}
      onOpenChange={(e) => props.onOpenChange?.(e.open)}
    >
      <View>{props.children}</View>
    </BasePopover>
  )
}

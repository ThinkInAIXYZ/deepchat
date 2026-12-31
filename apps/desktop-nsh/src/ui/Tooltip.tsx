import { Text, View, type JSX } from 'nsh'
import { Tooltip as BaseTooltip, type Placement } from 'nsh/base'

export interface TooltipProps {
  text: string
  placement?: Placement
  disabled?: boolean
  children: JSX.Element
}

export function Tooltip(props: TooltipProps) {
  return (
    <BaseTooltip
      placement={props.placement ?? 'top'}
      disabled={props.disabled}
      class="rounded-md bg-popover border border-border px-2 py-1"
    >
      <View>
        {props.children}
        <Text class="text-xs text-popover-foreground">{props.text}</Text>
      </View>
    </BaseTooltip>
  )
}

import { Text, View, type StyleProp, type ViewStyle } from 'nsh'

export type StatusKind = 'connected' | 'connecting' | 'idle' | 'warning' | 'error'

export interface StatusPillProps {
  status: StatusKind
  label: string
  class?: string
  style?: StyleProp<ViewStyle>
}

const DOT_CLASSES: Record<StatusKind, string> = {
  connected: 'bg-success',
  connecting: 'bg-info',
  idle: 'bg-muted-foreground',
  warning: 'bg-warning',
  error: 'bg-destructive'
}

export function StatusPill(props: StatusPillProps) {
  return (
    <View
      class={`flex-row items-center gap-1.5 px-2.5 py-1 rounded-full bg-secondary border border-border self-start ${props.class ?? ''}`}
      style={props.style}
    >
      <View
        class={`w-2 h-2 rounded-full ${DOT_CLASSES[props.status]} ${
          props.status === 'connecting' ? 'animate-pulse' : ''
        }`}
      />
      <Text class="text-xs font-medium text-foreground">{props.label}</Text>
    </View>
  )
}

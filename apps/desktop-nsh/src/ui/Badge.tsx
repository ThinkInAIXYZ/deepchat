import { Text, View, type StyleProp, type ViewStyle } from 'nsh'

export type BadgeVariant =
  | 'default'
  | 'secondary'
  | 'outline'
  | 'success'
  | 'warning'
  | 'destructive'
  | 'info'

export interface BadgeProps {
  label: string
  variant?: BadgeVariant
  class?: string
  style?: StyleProp<ViewStyle>
}

const CONTAINER_CLASSES: Record<BadgeVariant, string> = {
  default: 'bg-primary border border-transparent',
  secondary: 'bg-secondary border border-transparent',
  outline: 'bg-transparent border border-border',
  success: 'bg-success-bg border border-border',
  warning: 'bg-warning-bg border border-border',
  destructive: 'bg-destructive/15 border border-destructive/40',
  info: 'bg-info-bg border border-border'
}

const TEXT_CLASSES: Record<BadgeVariant, string> = {
  default: 'text-primary-foreground',
  secondary: 'text-secondary-foreground',
  outline: 'text-foreground',
  success: 'text-success',
  warning: 'text-warning',
  destructive: 'text-destructive',
  info: 'text-info'
}

export function Badge(props: BadgeProps) {
  const variant = () => props.variant ?? 'secondary'
  return (
    <View
      class={`px-2 py-0.5 rounded-full self-start ${CONTAINER_CLASSES[variant()]} ${props.class ?? ''}`}
      style={props.style}
    >
      <Text class={`text-xs font-medium ${TEXT_CLASSES[variant()]}`}>{props.label}</Text>
    </View>
  )
}

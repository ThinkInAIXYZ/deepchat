import { Text, token, View, type JSX, type StyleProp, type ViewStyle } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { nativeSpringTransition } from '../stores/app'
import { Icon, type IconName } from './Icon'

export type ButtonVariant = 'primary' | 'secondary' | 'outline' | 'ghost' | 'destructive'
export type ButtonSize = 'sm' | 'md' | 'lg' | 'icon'

export interface ButtonProps {
  variant?: ButtonVariant
  size?: ButtonSize
  disabled?: boolean
  loading?: boolean
  selected?: boolean
  icon?: IconName
  label?: string
  accessibilityLabel?: string
  testID?: string
  class?: string
  style?: StyleProp<ViewStyle>
  onPress?: () => void
  children?: JSX.Element | JSX.Element[] | string
}

const VARIANT_CLASSES: Record<ButtonVariant, string> = {
  primary: 'bg-primary border border-transparent hover:opacity-90 active:opacity-80',
  secondary: 'bg-secondary border border-border hover:bg-accent active:opacity-80',
  outline: 'bg-transparent border border-border hover:bg-accent active:opacity-80',
  ghost: 'bg-transparent border border-transparent hover:bg-accent active:opacity-80',
  destructive: 'bg-destructive border border-transparent hover:opacity-90 active:opacity-80'
}

const SIZE_CLASSES: Record<ButtonSize, string> = {
  sm: 'h-7 px-2.5 rounded-md gap-1.5',
  md: 'h-8 px-3 rounded-md gap-2',
  lg: 'h-10 px-4 rounded-lg gap-2',
  icon: 'h-8 w-8 rounded-md justify-center items-center'
}

function resolveTextClass(variant: ButtonVariant): string {
  switch (variant) {
    case 'primary':
      return 'text-primary-foreground font-medium text-sm'
    case 'destructive':
      return 'text-destructive-foreground font-medium text-sm'
    default:
      return 'text-foreground font-medium text-sm'
  }
}

function resolveIconColor(variant: ButtonVariant): string {
  switch (variant) {
    case 'primary':
      return token('primary-foreground')
    case 'destructive':
      return token('destructive-foreground')
    default:
      return token('foreground')
  }
}

export function Button(props: ButtonProps) {
  const variant = () => props.variant ?? 'secondary'
  const size = () => props.size ?? 'md'

  return (
    <BaseButton
      disabled={Boolean(props.disabled || props.loading)}
      busy={Boolean(props.loading)}
      selected={Boolean(props.selected)}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      testID={props.testID}
      onPress={() => {
        if (!props.disabled && !props.loading) {
          props.onPress?.()
        }
      }}
      class={`flex-row items-center justify-center transition-colors duration-150 ease-out disabled:opacity-45 ${VARIANT_CLASSES[variant()]} ${SIZE_CLASSES[size()]} ${props.class ?? ''}`}
      style={[{ borderCurve: 'continuous', ...nativeSpringTransition(360, 28) }, props.style]}
    >
      <View class="flex-row items-center justify-center gap-1.5">
        <If when={Boolean(props.loading)}>
          <Icon
            name="loader-2"
            size={14}
            color={resolveIconColor(variant())}
            class="animate-spin"
          />
        </If>
        <If when={!props.loading && Boolean(props.icon)}>
          <Icon name={props.icon!} size={14} color={resolveIconColor(variant())} />
        </If>
        <If when={Boolean(props.label)}>
          <Text class={resolveTextClass(variant())}>{props.label}</Text>
        </If>
        {props.children}
      </View>
    </BaseButton>
  )
}

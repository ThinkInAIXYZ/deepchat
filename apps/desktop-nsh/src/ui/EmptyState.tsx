import { Text, token, View } from 'nsh'
import { Button } from './Button'
import { Icon, type IconName } from './Icon'

export interface EmptyStateProps {
  icon?: IconName
  title: string
  description?: string
  actionLabel?: string
  onAction?: () => void
}

export function EmptyState(props: EmptyStateProps) {
  return (
    <View class="flex-1 items-center justify-center p-8 gap-3">
      <If when={() => Boolean(props.icon)}>
        <View class="w-10 h-10 rounded-full bg-secondary items-center justify-center">
          <Icon name={props.icon!} size={20} color={token('muted-foreground')} />
        </View>
      </If>
      <View class="items-center gap-1">
        <Text class="text-sm font-semibold text-foreground">{props.title}</Text>
        <If when={() => Boolean(props.description)}>
          <Text class="text-xs text-muted-foreground text-center">{props.description}</Text>
        </If>
      </View>
      <If when={() => Boolean(props.actionLabel && props.onAction)}>
        <Button variant="primary" size="sm" label={props.actionLabel!} onPress={props.onAction!} />
      </If>
    </View>
  )
}

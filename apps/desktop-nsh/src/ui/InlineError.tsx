import { Text, token, View } from 'nsh'
import { Button } from './Button'
import { Icon } from './Icon'

export interface InlineErrorProps {
  message: string
  retryLabel?: string
  onRetry?: () => void
}

export function InlineError(props: InlineErrorProps) {
  return (
    <View class="flex-row items-center justify-between gap-3 rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2">
      <View class="flex-row items-center gap-2 flex-1">
        <Icon name="alert-circle" size={16} color={token('destructive')} />
        <Text class="text-xs text-destructive flex-1">{props.message}</Text>
      </View>
      <If when={() => Boolean(props.onRetry)}>
        <Button
          variant="outline"
          size="sm"
          label={props.retryLabel ?? 'Retry'}
          onPress={props.onRetry!}
        />
      </If>
    </View>
  )
}

import { Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import type { PendingAttachment } from '../../stores/chatStreamStore'
import { Icon } from '../../ui'

export interface AttachmentShelfProps {
  attachments: PendingAttachment[]
  onRemove: (id: string) => void
}

export function AttachmentShelf(props: AttachmentShelfProps) {
  return (
    <If when={props.attachments.length > 0}>
      <View class="flex-row flex-wrap gap-1.5 px-3 pt-2">
        <Each of={props.attachments}>
          {(att) => (
            <View class="flex-row items-center gap-1.5 rounded-lg border border-border bg-secondary px-2 py-1">
              <Icon name={att().mimeType.startsWith('image/') ? 'image' : 'file'} size={12} />
              <Text class="text-xs text-foreground truncate">{att().name}</Text>
              <BaseButton
                accessibilityLabel={`Remove ${att().name}`}
                onPress={() => props.onRemove(att().id)}
                class="p-0.5 rounded hover:bg-accent"
              >
                <Icon name="x" size={12} />
              </BaseButton>
            </View>
          )}
        </Each>
      </View>
    </If>
  )
}

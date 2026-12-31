import { Image, Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import type { UserMessageInlineItem } from '@shared/types/agent-interface'
import type { PendingAttachment } from '../../stores/sessionStore'
import { Icon } from '../../ui'

export interface AttachmentShelfProps {
  attachments: PendingAttachment[]
  inlineItems?: UserMessageInlineItem[]
  onRemove: (id: string) => void
  onRemoveInlineItem?: (index: number) => void
}

function inlineItemLabel(item: UserMessageInlineItem): string {
  if (item.type === 'session') return `@${item.title || item.sessionId}`
  if (item.type === 'file-reference') return `@${item.relativePath || item.filePath}`
  if (item.type === 'file') return `@${item.fileName}`
  return `@${item.skillName}`
}

export function AttachmentShelf(props: AttachmentShelfProps) {
  const hasItems = () =>
    props.attachments.length > 0 || (props.inlineItems && props.inlineItems.length > 0)

  return (
    <If when={Boolean(hasItems())}>
      <View testID="composer-attachment-shelf" class="flex-row flex-wrap gap-1.5 px-3 pt-2">
        <Each of={props.attachments}>
          {(att) => {
            const isImg = () => att().mimeType.startsWith('image/')
            const thumb = () =>
              att().previewUri || (att().path.startsWith('/') ? `file://${att().path}` : null)
            return (
              <View class="flex-row items-center gap-1.5 rounded-lg border border-border bg-secondary px-2 py-1">
                <If when={isImg() && Boolean(thumb())}>
                  <Image src={thumb()!} style={{ width: 20, height: 20 }} class="rounded-sm" />
                </If>
                <If when={!isImg() || !thumb()}>
                  <Icon name={isImg() ? 'image' : 'file'} size={12} />
                </If>
                <Text class="text-xs text-foreground truncate" style={{ maxWidth: 180 }}>
                  {att().name}
                </Text>
                <BaseButton
                  accessibilityLabel={`Remove ${att().name}`}
                  onPress={() => props.onRemove(att().id)}
                  class="p-0.5 rounded hover:bg-accent"
                >
                  <Icon name="x" size={12} />
                </BaseButton>
              </View>
            )
          }}
        </Each>

        <Each of={props.inlineItems ?? []}>
          {(item, index) => (
            <View class="flex-row items-center gap-1.5 rounded-lg border border-primary/30 bg-primary/10 px-2 py-1">
              <Icon
                name={
                  item().type === 'session'
                    ? 'message-square'
                    : item().type === 'skill'
                      ? 'sparkles'
                      : 'file-code'
                }
                size={12}
              />
              <Text class="text-xs text-foreground truncate" style={{ maxWidth: 200 }}>
                {inlineItemLabel(item())}
              </Text>
              <If when={Boolean(props.onRemoveInlineItem)}>
                <BaseButton
                  accessibilityLabel="Remove reference"
                  onPress={() => props.onRemoveInlineItem?.(index())}
                  class="p-0.5 rounded hover:bg-accent"
                >
                  <Icon name="x" size={12} />
                </BaseButton>
              </If>
            </View>
          )}
        </Each>
      </View>
    </If>
  )
}

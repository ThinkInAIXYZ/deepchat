import { Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { Badge, Icon, type IconName } from '../../ui'
import type { ComposerChipKind, ComposerSuggestionItem } from './extensions'

function iconForKind(kind: ComposerChipKind): IconName {
  switch (kind) {
    case 'file':
      return 'file-code'
    case 'skill':
      return 'sparkles'
    case 'session':
      return 'message-square'
    case 'command':
      return 'command'
    default:
      return 'at-sign'
  }
}

export interface SuggestionPopoverProps {
  items: ComposerSuggestionItem[]
  highlightedIndex: number
  onSelect: (item: ComposerSuggestionItem) => void
}

export function SuggestionPopover(props: SuggestionPopoverProps) {
  return (
    <If when={props.items.length > 0}>
      <View
        testID="composer-suggestion-popover"
        class="mx-4 mb-1 rounded-xl border border-border bg-popover p-1.5 gap-0.5"
      >
        <Each of={props.items}>
          {(item, index) => (
            <BaseButton
              testID={`suggestion-item-${item().id}`}
              selected={index() === props.highlightedIndex}
              onPress={() => props.onSelect(item())}
              class="flex-row items-center justify-between gap-2 px-2.5 py-1.5 rounded-md hover:bg-accent selected:bg-accent"
            >
              <View class="flex-row items-center gap-2 flex-1">
                <Icon name={iconForKind(item().kind)} size={14} />
                <Text class="text-sm font-medium text-popover-foreground">{item().label}</Text>
                <If when={Boolean(item().detail)}>
                  <Text class="text-xs text-muted-foreground flex-1 truncate">{item().detail}</Text>
                </If>
              </View>
              <Badge label={item().kind} variant="outline" />
            </BaseButton>
          )}
        </Each>
      </View>
    </If>
  )
}

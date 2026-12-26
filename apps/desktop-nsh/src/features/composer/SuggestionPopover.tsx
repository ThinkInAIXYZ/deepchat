import { Scroll, Text, token, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { Badge, Icon, Spinner, tr, type IconName } from '../../ui'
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
    case 'prompt':
      return 'book-open'
    case 'tool':
      return 'wrench'
    default:
      return 'at-sign'
  }
}

function labelForKind(kind: ComposerChipKind): string {
  switch (kind) {
    case 'file':
      return tr('chat.composer.suggestionKind.file')
    case 'skill':
      return tr('chat.composer.suggestionKind.skill')
    case 'session':
      return tr('chat.composer.suggestionKind.session')
    case 'command':
      return tr('chat.composer.suggestionKind.command')
    case 'prompt':
      return tr('settings.mcp.tabs.prompts')
    case 'tool':
      return tr('settings.mcp.tabs.tools')
    case 'mention':
      return tr('chat.composer.suggestionKind.mention')
  }
}

function groupLabelForKind(kind: ComposerChipKind): string {
  switch (kind) {
    case 'file':
      return tr('chat.sessionReference.groups.file')
    case 'session':
      return tr('chat.sessionReference.groups.session')
    case 'command':
      return tr('chat.composer.suggestionKind.command')
    case 'skill':
      return tr('settings.skills.title')
    case 'prompt':
      return tr('settings.mcp.tabs.prompts')
    case 'tool':
      return tr('settings.mcp.tabs.tools')
    case 'mention':
      return tr('chat.composer.suggestionKind.mention')
  }
}

function detailText(item: ComposerSuggestionItem): string | undefined {
  return item.detailKey ? tr(item.detailKey) : item.detail
}

export interface SuggestionPopoverProps {
  items: ComposerSuggestionItem[]
  highlightedIndex: number
  loading?: boolean
  error?: string | null
  emptyMessage?: string | null
  onSelect: (item: ComposerSuggestionItem) => void
}

export function SuggestionPopover(props: SuggestionPopoverProps) {
  const isOpen = () =>
    props.items.length > 0 ||
    Boolean(props.loading) ||
    Boolean(props.error) ||
    Boolean(props.emptyMessage)

  return (
    <If when={isOpen()}>
      <View
        testID="composer-suggestion-popover"
        class="mx-4 mb-1 rounded-xl border border-border bg-popover p-1.5 gap-0.5"
      >
        <If when={props.items.length > 0}>
          <Scroll class="w-full" style={{ maxHeight: 260 }}>
            <View class="gap-0.5">
              <Each of={props.items} key={(item) => item.id}>
                {(item, index) => {
                  const showGroupHeader = () => {
                    const idx = index()
                    if (idx === 0) return true
                    return props.items[idx - 1]?.kind !== item().kind
                  }
                  return (
                    <View class="gap-0.5">
                      <If when={showGroupHeader()}>
                        <View class={index() > 0 ? 'px-2.5 pt-2 pb-0.5' : 'px-2.5 pt-1 pb-0.5'}>
                          <Text class="text-xs font-medium text-muted-foreground">
                            {groupLabelForKind(item().kind)}
                          </Text>
                        </View>
                      </If>
                      <BaseButton
                        testID={`suggestion-item-${item().id}`}
                        selected={index() === props.highlightedIndex}
                        onPress={() => props.onSelect(item())}
                        class="flex-row items-center justify-between gap-2 px-2.5 py-1.5 rounded-md hover:bg-accent selected:bg-accent"
                      >
                        <View class="flex-row items-center gap-2 flex-1 min-w-0">
                          <Icon name={iconForKind(item().kind)} size={14} />
                          <Text class="text-sm font-medium text-popover-foreground truncate">
                            {item().label}
                          </Text>
                          <If when={Boolean(detailText(item()))}>
                            <Text class="text-xs text-muted-foreground flex-1 truncate">
                              {detailText(item())}
                            </Text>
                          </If>
                        </View>
                        <Badge label={labelForKind(item().kind)} variant="outline" />
                      </BaseButton>
                    </View>
                  )
                }}
              </Each>
            </View>
          </Scroll>
        </If>

        <If when={Boolean(props.loading)}>
          <View class="flex-row items-center gap-2 px-2.5 py-1.5">
            <Spinner size={12} color={token('muted-foreground')} />
            <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
          </View>
        </If>

        <If when={!props.loading && Boolean(props.error)}>
          <View class="flex-row items-center gap-1.5 px-2.5 py-1.5">
            <Icon name="circle-alert" size={13} color={token('destructive')} />
            <Text class="text-xs text-destructive flex-1">{props.error}</Text>
          </View>
        </If>

        <If
          when={
            !props.loading &&
            !props.error &&
            props.items.length === 0 &&
            Boolean(props.emptyMessage)
          }
        >
          <View class="px-2.5 py-1.5">
            <Text class="text-xs text-muted-foreground">{props.emptyMessage}</Text>
          </View>
        </If>
      </View>
    </If>
  )
}

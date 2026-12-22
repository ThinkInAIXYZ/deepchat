import { Text, View } from 'nsh'
import {
  activeSearchMatches,
  chatSearchActiveIndex,
  chatSearchJumpTick,
  chatSearchQuery,
  stepChatSearchMatch
} from '../../stores/chatStreamStore'
import { chatSearchOpen } from '../../stores/uiLayoutStore'
import { Button, Input, tr } from '../../ui'

export function MessageSearchBar() {
  const total = () => activeSearchMatches().length
  const displayIndex = () => (total() === 0 ? 0 : Math.min(chatSearchActiveIndex() + 1, total()))

  const closeSearch = () => {
    chatSearchQuery.set('')
    chatSearchActiveIndex.set(0)
    chatSearchOpen.set(false)
  }

  return (
    <If when={chatSearchOpen()}>
      <View
        testID="chat-search-bar"
        class="flex-row items-center gap-1.5 px-4 py-2 border-b border-border bg-card"
      >
        <Input
          testID="chat-search-input"
          class="flex-1"
          value={chatSearchQuery()}
          placeholder={tr('chat.sidebar.searchCommand')}
          autoFocus
          onChange={(v) => {
            chatSearchQuery.set(v)
            chatSearchActiveIndex.set(0)
            if (v.trim()) {
              chatSearchJumpTick.update((n) => n + 1)
            }
          }}
          onSubmit={() => stepChatSearchMatch(1)}
        />
        <Text testID="chat-search-count" class="text-xs text-muted-foreground px-1">
          {total() > 0 ? `${displayIndex()} / ${total()}` : '0 / 0'}
        </Text>
        <Button
          testID="chat-search-prev-btn"
          variant="ghost"
          size="icon"
          icon="chevron-up"
          disabled={total() === 0}
          accessibilityLabel="Previous match"
          onPress={() => stepChatSearchMatch(-1)}
        />
        <Button
          testID="chat-search-next-btn"
          variant="ghost"
          size="icon"
          icon="chevron-down"
          disabled={total() === 0}
          accessibilityLabel="Next match"
          onPress={() => stepChatSearchMatch(1)}
        />
        <Button
          testID="chat-search-close-btn"
          variant="ghost"
          size="icon"
          icon="x"
          accessibilityLabel={tr('common.close')}
          onPress={closeSearch}
        />
      </View>
    </If>
  )
}

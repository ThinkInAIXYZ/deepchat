import { Text, View } from 'nsh'
import { activeMessages, chatSearchQuery } from '../../stores/chatStreamStore'
import { chatSearchOpen } from '../../stores/uiLayoutStore'
import { Button, Input } from '../../ui'

export function MessageSearchBar() {
  const matchCount = () => {
    const q = chatSearchQuery().trim().toLowerCase()
    if (!q) return 0
    return activeMessages().reduce(
      (sum, msg) => sum + msg.blocks.filter((b) => b.content.toLowerCase().includes(q)).length,
      0
    )
  }

  return (
    <If when={chatSearchOpen()}>
      <View class="flex-row items-center gap-2 px-4 py-2 border-b border-border bg-card">
        <Input
          testID="chat-search-input"
          class="flex-1"
          value={chatSearchQuery()}
          placeholder="Search in conversation..."
          autoFocus
          onChange={(v) => chatSearchQuery.set(v)}
        />
        <Text class="text-xs text-muted-foreground">{`${matchCount()} matches`}</Text>
        <Button
          variant="ghost"
          size="icon"
          icon="x"
          accessibilityLabel="Close search"
          onPress={() => {
            chatSearchQuery.set('')
            chatSearchOpen.set(false)
          }}
        />
      </View>
    </If>
  )
}

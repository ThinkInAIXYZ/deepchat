import { List, View } from 'nsh'
import { activeMessages, autoFollow } from '../../stores/chatStreamStore'
import { Button, EmptyState } from '../../ui'
import { MessageCard } from './blocks/MessageBlocks'

/**
 * Single scroll owner for the chat conversation view.
 * User scrolling up disables autoFollow and surfaces ScrollToLatestPill without ever stealing reading position.
 */
export function MessageList() {
  return (
    <View class="flex-1 relative">
      <If when={activeMessages().length === 0}>
        <EmptyState
          icon="sparkles"
          title="Start a conversation"
          description="Type a prompt below, attach files, or type @ to mention skills, sessions, and workspace files."
        />
      </If>

      <If when={activeMessages().length > 0}>
        <List
          testID="chat-message-list"
          each={activeMessages()}
          keyExtractor={(item) => item.id}
          initialScrollAtEnd
          class="flex-1 px-4"
          onScroll={(ev) => {
            const distanceFromBottom = ev.contentSize.height - (ev.offset.y + ev.size.height)
            if (distanceFromBottom > 80 && autoFollow()) {
              autoFollow.set(false)
            } else if (distanceFromBottom <= 24 && !autoFollow()) {
              autoFollow.set(true)
            }
          }}
        >
          {(item) => (
            <View class="w-full items-center">
              <View class="w-full" style={{ maxWidth: 780 }}>
                <MessageCard message={item()} />
              </View>
            </View>
          )}
        </List>
      </If>

      <If when={!autoFollow() && activeMessages().length > 0}>
        <View class="absolute bottom-3 right-6">
          <Button
            testID="scroll-to-latest-pill"
            variant="secondary"
            size="sm"
            icon="arrow-down"
            label="Latest"
            onPress={() => autoFollow.set(true)}
          />
        </View>
      </If>
    </View>
  )
}

import { List, View } from 'nsh'
import { activeMessages, autoFollow, isActiveMessagesLoading } from '../../stores/chatStreamStore'
import { Button, EmptyState, Skeleton, tr } from '../../ui'
import { MessageCard } from './blocks/MessageBlocks'

/**
 * Single scroll owner for the chat conversation view.
 * User scrolling up disables autoFollow and surfaces ScrollToLatestPill without ever stealing reading position.
 */
export function MessageList() {
  return (
    <View class="flex-1 relative">
      <If when={isActiveMessagesLoading() && activeMessages().length === 0}>
        <View testID="chat-messages-loading" class="flex-1 items-center px-6 pt-8">
          <View class="w-full gap-4" style={{ maxWidth: 780 }}>
            <View class="w-full items-end">
              <Skeleton class="h-10 w-64 rounded-xl" />
            </View>
            <View class="w-full gap-2">
              <Skeleton class="h-4 w-32 rounded" />
              <Skeleton class="h-20 w-full rounded-xl" />
            </View>
            <View class="w-full items-end">
              <Skeleton class="h-10 w-48 rounded-xl" />
            </View>
            <View class="w-full gap-2">
              <Skeleton class="h-4 w-28 rounded" />
              <Skeleton class="h-16 w-4/5 rounded-xl" />
            </View>
          </View>
        </View>
      </If>

      <If when={!isActiveMessagesLoading() && activeMessages().length === 0}>
        <EmptyState
          icon="sparkles"
          title={tr('chat.newThread.title')}
          description={tr('chat.input.placeholder')}
        />
      </If>

      <If when={activeMessages().length > 0}>
        <List
          testID="chat-message-list"
          each={activeMessages()}
          keyExtractor={(item) => item.id}
          initialScrollAtEnd
          class="flex-1"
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
            <View class="w-full items-center px-6">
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
            label={tr('common.scrollToBottom')}
            onPress={() => autoFollow.set(true)}
          />
        </View>
      </If>
    </View>
  )
}

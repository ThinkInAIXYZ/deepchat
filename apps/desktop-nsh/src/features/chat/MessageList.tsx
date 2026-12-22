import { List, Text, token, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import {
  activeMessages,
  activeMessagesHasMore,
  activeOlderMessagesError,
  autoFollow,
  isActiveLoadingOlderMessages,
  isActiveMessagesLoading,
  loadOlderMessages
} from '../../stores/chatStreamStore'
import { activeSessionId } from '../../stores/sessionStore'
import { Button, EmptyState, Icon, Skeleton, tr } from '../../ui'
import { MessageCard } from './blocks/MessageBlocks'

/**
 * Single scroll owner for the chat conversation view.
 * Loads the latest 40 messages first and paginates older history lazily when scrolling near top.
 */
export function MessageList() {
  const triggerLoadOlder = () => {
    const sid = activeSessionId()
    if (!sid || !activeMessagesHasMore() || isActiveLoadingOlderMessages()) return
    void loadOlderMessages(sid)
  }

  return (
    <View class="flex-1 relative">
      <If when={isActiveMessagesLoading() && activeMessages().length === 0}>
        <View testID="chat-messages-loading" class="flex-1 items-center px-6 pt-8">
          <View class="w-full gap-6" style={{ maxWidth: 780 }}>
            <View class="w-full items-end">
              <Skeleton width={220} height={38} class="rounded-xl" />
            </View>
            <View class="w-full flex-row items-start gap-2.5">
              <Skeleton width={18} height={18} class="rounded-sm mt-0.5" />
              <View class="flex-1 gap-2">
                <Skeleton width={96} height={12} class="rounded-full" />
                <Skeleton width="92%" height={13} class="rounded-full" />
                <Skeleton width="78%" height={13} class="rounded-full" />
                <Skeleton width="54%" height={13} class="rounded-full" />
              </View>
            </View>
            <View class="w-full items-end">
              <Skeleton width={160} height={36} class="rounded-xl" />
            </View>
            <View class="w-full flex-row items-start gap-2.5">
              <Skeleton width={18} height={18} class="rounded-sm mt-0.5" />
              <View class="flex-1 gap-2">
                <Skeleton width={88} height={12} class="rounded-full" />
                <Skeleton width="84%" height={13} class="rounded-full" />
                <Skeleton width="62%" height={13} class="rounded-full" />
              </View>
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
          header={
            <If when={activeMessagesHasMore() || isActiveLoadingOlderMessages()}>
              <View class="w-full items-center py-3">
                <BaseButton
                  testID="chat-load-older-btn"
                  disabled={isActiveLoadingOlderMessages()}
                  onPress={triggerLoadOlder}
                  class="flex-row items-center gap-1.5 px-3 py-1 rounded-full transition-colors duration-150 hover:bg-accent disabled:opacity-60"
                >
                  <If when={isActiveLoadingOlderMessages()}>
                    <Icon
                      name="loader-2"
                      size={12}
                      color={token('muted-foreground')}
                      class="animate-spin"
                    />
                  </If>
                  <Text
                    class={
                      activeOlderMessagesError()
                        ? 'text-xs text-destructive'
                        : 'text-xs text-muted-foreground'
                    }
                  >
                    {isActiveLoadingOlderMessages()
                      ? tr('common.loading')
                      : activeOlderMessagesError()
                        ? tr('chat.sidebar.loadMoreFailed')
                        : tr('chat.sidebar.showMore')}
                  </Text>
                </BaseButton>
              </View>
            </If>
          }
          onScroll={(ev) => {
            const distanceFromBottom = ev.contentSize.height - (ev.offset.y + ev.size.height)
            if (distanceFromBottom > 80 && autoFollow()) {
              autoFollow.set(false)
            } else if (distanceFromBottom <= 24 && !autoFollow()) {
              autoFollow.set(true)
            }
            if (
              ev.offset.y <= 96 &&
              activeMessagesHasMore() &&
              !isActiveLoadingOlderMessages() &&
              !activeOlderMessagesError()
            ) {
              triggerLoadOlder()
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

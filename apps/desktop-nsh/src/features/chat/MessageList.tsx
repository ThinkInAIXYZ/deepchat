import { cleanup, createMotion, effect, List, Text, token, View, type ListRef } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import {
  activeMessages,
  activeMessagesHasMore,
  activeOlderMessagesError,
  autoFollow,
  isActiveLoadingOlderMessages,
  isActiveMessagesLoading,
  loadOlderMessages,
  scrollToBottomTick
} from '../../stores/chatStreamStore'
import { activeSessionId } from '../../stores/sessionStore'
import { Button, EmptyState, Skeleton, Spinner, tr } from '../../ui'
import { MessageCard } from './blocks/MessageBlocks'

function ScrollToLatestPill(props: { onPress: () => void }) {
  const enter = createMotion({ enter: 'fadeInUp', duration: 160 })
  cleanup(() => enter.stop())
  return (
    <View class="absolute bottom-3 right-6" style={enter.style}>
      <Button
        testID="scroll-to-latest-pill"
        variant="secondary"
        size="sm"
        icon="arrow-down"
        label={tr('common.scrollToBottom')}
        onPress={props.onPress}
      />
    </View>
  )
}

/**
 * Single scroll owner for the chat conversation view.
 * Loads the latest 40 messages first, stays pinned to the bottom on send/stream,
 * and paginates older history lazily when scrolling near top without losing scroll anchor.
 */
export function MessageList() {
  let listRef: ListRef | undefined
  let lastSessionId: string | null = null
  let lastTailMessageId: string | null = null

  const scrollToEndSafely = (animated: boolean) => {
    queueMicrotask(() => {
      listRef?.scrollToEnd({ animated })
    })
    const timer = setTimeout(() => {
      if (autoFollow()) {
        listRef?.scrollToEnd({ animated })
      }
    }, 48)
    return () => clearTimeout(timer)
  }

  // Explicit scroll-to-bottom requests (sending a message, clicking "scroll to bottom").
  effect(() => {
    const tick = scrollToBottomTick()
    if (tick === 0 || activeMessages().length === 0) return
    return scrollToEndSafely(true)
  })

  // Auto-scroll when switching sessions or when a new message appends at the tail while following.
  effect(() => {
    const sid = activeSessionId()
    const msgs = activeMessages()
    const tailId = msgs.length > 0 ? msgs[msgs.length - 1].id : null
    if (sid !== lastSessionId) {
      lastSessionId = sid
      lastTailMessageId = tailId
      if (msgs.length > 0) {
        return scrollToEndSafely(false)
      }
      return
    }
    if (tailId && tailId !== lastTailMessageId) {
      lastTailMessageId = tailId
      if (autoFollow()) {
        return scrollToEndSafely(true)
      }
    }
    return
  })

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
          ref={(node) => {
            listRef = node
          }}
          testID="chat-message-list"
          each={activeMessages()}
          keyExtractor={(item) => item.id}
          initialScrollAtEnd
          maintainVisibleContentPosition={{ autoscrollToBottomThreshold: 96, animated: true }}
          onLoadMoreAtStart={triggerLoadOlder}
          class="flex-1"
          contentClass="pb-4"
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
                    <Spinner size={12} color={token('muted-foreground')} />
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
            if (distanceFromBottom > 96 && autoFollow()) {
              autoFollow.set(false)
            } else if (distanceFromBottom <= 32 && !autoFollow()) {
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
        <ScrollToLatestPill
          onPress={() => {
            autoFollow.set(true)
            listRef?.scrollToEnd({ animated: true })
          }}
        />
      </If>
    </View>
  )
}

import {
  Animated,
  AnimatedValue,
  cleanup,
  effect,
  List,
  reduceMotion,
  signal,
  Text,
  token,
  View,
  type ListRef
} from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { autoScrollEnabled, nativeGlassPillStyle, nativeMaterialEnabled } from '../../stores/app'
import {
  activeMessages,
  activeMessagesHasMore,
  activeOlderMessagesError,
  activeSearchMatches,
  autoFollow,
  chatSearchActiveIndex,
  chatSearchJumpTick,
  isActiveLoadingOlderMessages,
  isActiveMessagesLoading,
  loadOlderMessages,
  scrollToBottomTick
} from '../../stores/chatStreamStore'
import { activeSessionId } from '../../stores/sessionStore'
import { Button, EmptyState, Skeleton, Spinner, tr } from '../../ui'
import { MessageCard } from './blocks/MessageBlocks'

export interface MessageListProps {
  bottomInset?: number
  scrollPillBottomOffset?: number
}

function ScrollToLatestPill(props: {
  visible: boolean
  belowCount: number
  bottomOffset: number
  onPress: () => void
}) {
  const mounted = signal(props.visible)
  const opacity = new AnimatedValue(props.visible ? 1 : 0)
  const translateY = new AnimatedValue(props.visible ? 0 : 12)
  let hideTimer: ReturnType<typeof setTimeout> | null = null

  effect(() => {
    const show = props.visible
    if (hideTimer) {
      clearTimeout(hideTimer)
      hideTimer = null
    }
    if (reduceMotion()) {
      opacity.set(show ? 1 : 0)
      translateY.set(show ? 0 : 12)
      queueMicrotask(() => mounted.set(show))
      return
    }
    if (show) {
      queueMicrotask(() => mounted.set(true))
      void Animated.parallel([
        Animated.timing(opacity, { toValue: 1, duration: 160, easing: 'easeOut' }),
        Animated.timing(translateY, { toValue: 0, duration: 160, easing: 'easeOut' })
      ]).start()
    } else {
      void Animated.parallel([
        Animated.timing(opacity, { toValue: 0, duration: 140, easing: 'easeIn' }),
        Animated.timing(translateY, { toValue: 12, duration: 140, easing: 'easeIn' })
      ]).start()
      hideTimer = setTimeout(() => {
        mounted.set(false)
      }, 150)
    }
  })

  cleanup(() => {
    if (hideTimer) clearTimeout(hideTimer)
  })

  const label = () =>
    props.belowCount > 0
      ? `${tr('common.scrollToBottom')} (${props.belowCount})`
      : tr('common.scrollToBottom')

  return (
    <If when={mounted()}>
      <View
        class="absolute right-8"
        style={{ bottom: props.bottomOffset, opacity, transform: [{ translateY }] }}
      >
        <Button
          testID="scroll-to-latest-pill"
          variant="secondary"
          size="sm"
          icon="arrow-down"
          label={label()}
          class={nativeMaterialEnabled() ? 'rounded-full px-3' : undefined}
          style={
            nativeMaterialEnabled()
              ? nativeGlassPillStyle({ interactive: true, radius: 999, elevated: true })
              : undefined
          }
          onPress={props.onPress}
        />
      </View>
    </If>
  )
}

/**
 * Single scroll owner for the chat conversation view.
 * Supports lazy 40-message pagination, autoScrollEnabled preference (M05),
 * search match jump-to-index (C01), right-edge turn minimap (C02),
 * smooth enter/exit scroll-to-latest pill (L01), and below-viewport message count (L02).
 */
export function MessageList(props: MessageListProps = {}) {
  let listRef: ListRef | undefined
  let lastSessionId: string | null = null
  let lastTailMessageId: string | null = null
  let lastTailBlockCount = 0

  const activeTurnIndex = signal(0)
  const messagesBelowCount = signal(0)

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

  // Jump to active search match (C01).
  effect(() => {
    const tick = chatSearchJumpTick()
    if (tick === 0) return
    const matches = activeSearchMatches()
    const match = matches[chatSearchActiveIndex()]
    if (!match) return
    queueMicrotask(() => {
      autoFollow.set(false)
      listRef?.scrollToIndex({
        index: match.messageIndex,
        animated: !reduceMotion(),
        viewPosition: 0.35
      })
    })
  })

  // Auto-scroll when switching sessions, when a new message appends, or when new blocks append to the streaming tail.
  effect(() => {
    const sid = activeSessionId()
    const msgs = activeMessages()
    const tail = msgs.length > 0 ? msgs[msgs.length - 1] : null
    const tailId = tail ? (tail.renderKey ?? tail.id) : null
    const tailBlockCount = tail ? tail.blocks.length : 0
    if (sid !== lastSessionId) {
      lastSessionId = sid
      lastTailMessageId = tailId
      lastTailBlockCount = tailBlockCount
      queueMicrotask(() => {
        messagesBelowCount.set(0)
        activeTurnIndex.set(Math.max(0, msgs.length - 1))
      })
      if (msgs.length > 0) {
        return scrollToEndSafely(false)
      }
      return
    }
    if (tailId && tailId !== lastTailMessageId) {
      lastTailMessageId = tailId
      lastTailBlockCount = tailBlockCount
      if (autoFollow() && autoScrollEnabled()) {
        return scrollToEndSafely(true)
      }
      queueMicrotask(() => {
        messagesBelowCount.update((c) => c + 1)
      })
      return
    }
    if (tailId && tailBlockCount > lastTailBlockCount) {
      lastTailBlockCount = tailBlockCount
      if (autoFollow() && autoScrollEnabled()) {
        return scrollToEndSafely(true)
      }
      return
    }
    lastTailBlockCount = tailBlockCount
    return
  })

  const triggerLoadOlder = () => {
    const sid = activeSessionId()
    if (!sid || !activeMessagesHasMore() || isActiveLoadingOlderMessages()) return
    void loadOlderMessages(sid)
  }

  const minimapTurns = () => {
    const msgs = activeMessages()
    if (msgs.length < 3) return []
    return msgs.map((m, idx) => ({
      id: m.id,
      index: idx,
      role: m.role
    }))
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
        <View class="flex-1" style={{ paddingBottom: props.bottomInset ?? 16 }}>
          <EmptyState
            icon="sparkles"
            title={tr('chat.newThread.title')}
            description={tr('chat.input.placeholder')}
          />
        </View>
      </If>

      <If when={activeMessages().length > 0}>
        <List
          ref={(node) => {
            listRef = node
          }}
          testID="chat-message-list"
          each={activeMessages()}
          keyExtractor={(item) => item.renderKey ?? item.id}
          initialScrollAtEnd
          maintainVisibleContentPosition={
            autoScrollEnabled()
              ? { autoscrollToBottomThreshold: 96, animated: !reduceMotion() }
              : undefined
          }
          onLoadMoreAtStart={triggerLoadOlder}
          class="flex-1"
          contentStyle={{ paddingBottom: props.bottomInset ?? 16 }}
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
            const totalMsgs = activeMessages().length
            const distanceFromBottom = Math.max(
              0,
              ev.contentSize.height - (ev.offset.y + ev.size.height)
            )
            if (distanceFromBottom > 96 && autoFollow()) {
              autoFollow.set(false)
            } else if (distanceFromBottom <= 32 && !autoFollow()) {
              autoFollow.set(true)
            }

            if (totalMsgs > 0 && ev.contentSize.height > 0) {
              const avgRowHeight = Math.max(48, ev.contentSize.height / totalMsgs)
              const estBelow =
                distanceFromBottom <= 32
                  ? 0
                  : Math.min(
                      totalMsgs - 1,
                      Math.max(1, Math.round(distanceFromBottom / avgRowHeight))
                    )
              messagesBelowCount.set(estBelow)
              const bottomIdx = Math.max(0, Math.min(totalMsgs - 1, totalMsgs - 1 - estBelow))
              activeTurnIndex.set(bottomIdx)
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

      {/* Right-edge turn minimap navigation (C02) */}
      <If when={minimapTurns().length >= 3}>
        <View
          testID="chat-turn-minimap"
          class="absolute right-2 top-6 justify-center items-end gap-1"
          style={{ width: 20, bottom: (props.scrollPillBottomOffset ?? 12) + 36 }}
        >
          <Each of={minimapTurns().slice(-28)}>
            {(turn) => {
              const isCurrent = () => turn().index === activeTurnIndex()
              return (
                <BaseButton
                  testID={`minimap-turn-${turn().index}`}
                  accessibilityLabel={`Jump to turn ${turn().index + 1}`}
                  onPress={() => {
                    autoFollow.set(false)
                    activeTurnIndex.set(turn().index)
                    listRef?.scrollToIndex({
                      index: turn().index,
                      animated: !reduceMotion(),
                      viewPosition: 0.1
                    })
                  }}
                  class="py-0.5 px-1 items-end justify-center"
                >
                  <View
                    class={
                      isCurrent()
                        ? 'h-1 rounded-full bg-primary'
                        : turn().role === 'user'
                          ? 'h-0.5 rounded-full bg-foreground/50'
                          : 'h-0.5 rounded-full bg-muted-foreground/40'
                    }
                    style={{
                      width: isCurrent() ? 14 : turn().role === 'user' ? 10 : 7
                    }}
                  />
                </BaseButton>
              )
            }}
          </Each>
        </View>
      </If>

      <ScrollToLatestPill
        visible={!autoFollow() && activeMessages().length > 0}
        belowCount={messagesBelowCount()}
        bottomOffset={props.scrollPillBottomOffset ?? 12}
        onPress={() => {
          autoFollow.set(true)
          messagesBelowCount.set(0)
          listRef?.scrollToEnd({ animated: !reduceMotion() })
        }}
      />
    </View>
  )
}

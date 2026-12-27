import { cleanup, effect, keymap, Text, View, type InputRef } from 'nsh'
import { nativeGlassPillStyle, nativeMaterialEnabled } from '../../stores/app'
import {
  activeSearchMatches,
  chatSearchActiveIndex,
  chatSearchJumpTick,
  chatSearchQuery,
  resetChatSearchState,
  stepChatSearchMatch
} from '../../stores/chatStreamStore'
import { chatSearchOpen } from '../../stores/uiLayoutStore'
import { Button, Input, tr } from '../../ui'
import { focusChatComposerInput } from '../composer/ChatComposer'

let chatSearchInputRef: InputRef | null = null

export function registerChatSearchInputRef(ref: InputRef | null): void {
  chatSearchInputRef = ref
}

export function focusChatSearchInput(): void {
  const ref = chatSearchInputRef
  if (!ref) return
  ref.focus()
  const len = chatSearchQuery().length
  if (len > 0) {
    try {
      ref.setSelection(0, len)
    } catch {
      // ignore if backend does not support selection range updates
    }
  }
}

export function openChatSearch(): void {
  if (!chatSearchOpen()) {
    chatSearchOpen.set(true)
  }
  focusChatSearchInput()
  queueMicrotask(() => {
    if (chatSearchOpen()) {
      focusChatSearchInput()
    }
  })
}

export function closeChatSearch(): void {
  const wasOpen = chatSearchOpen()
  resetChatSearchState()
  if (wasOpen) {
    focusChatComposerInput()
    queueMicrotask(() => {
      if (!chatSearchOpen()) {
        focusChatComposerInput()
      }
    })
  }
}

export function MessageSearchBar() {
  const total = () => activeSearchMatches().length
  const displayIndex = () => {
    const count = total()
    if (count === 0) return 0
    const idx = chatSearchActiveIndex()
    if (idx < 0 || idx >= count) return 1
    return idx + 1
  }

  let shiftEnterHandledInTick = false

  const triggerPreviousMatch = () => {
    if (!chatSearchOpen()) return
    if (shiftEnterHandledInTick) return
    shiftEnterHandledInTick = true
    queueMicrotask(() => {
      shiftEnterHandledInTick = false
    })
    stepChatSearchMatch(-1)
  }

  const triggerNextMatchFromSubmit = () => {
    if (!chatSearchOpen()) return
    if (shiftEnterHandledInTick) return
    stepChatSearchMatch(1)
  }

  // Keep active match index valid if matches shrink or become empty while search is open.
  effect(() => {
    const count = activeSearchMatches().length
    const idx = chatSearchActiveIndex()
    if (count === 0) {
      if (idx !== 0) queueMicrotask(() => chatSearchActiveIndex.set(0))
    } else if (idx < 0 || idx >= count) {
      queueMicrotask(() => chatSearchActiveIndex.set(0))
    }
  })

  // Bind Escape and Shift+Enter ONLY while search is open so they never interfere
  // with Escape or Shift+Enter (newline) in the composer when search is closed.
  effect(() => {
    if (!chatSearchOpen()) {
      chatSearchInputRef = null
      return
    }
    try {
      return keymap.bind(
        {
          escape: () => {
            closeChatSearch()
          },
          'shift+enter': () => {
            triggerPreviousMatch()
          }
        },
        { when: 'always', overFocused: true, scope: 'window' }
      )
    } catch {
      return undefined
    }
  })

  cleanup(() => {
    chatSearchInputRef = null
  })

  return (
    <If when={chatSearchOpen()}>
      <View
        testID="chat-search-bar"
        class={
          nativeMaterialEnabled()
            ? 'flex-row items-center gap-1.5 mx-4 mt-2 mb-1 px-3 py-1.5 rounded-xl'
            : 'flex-row items-center gap-1.5 px-4 py-2 border-b border-border bg-card'
        }
        style={
          nativeMaterialEnabled() ? nativeGlassPillStyle({ radius: 14, elevated: true }) : undefined
        }
      >
        <Input
          testID="chat-search-input"
          class="flex-1"
          value={chatSearchQuery()}
          placeholder={tr('chat.sidebar.searchCommand')}
          autoFocus
          captureKeys={['escape', 'shift+enter']}
          inputRef={(ref) => {
            registerChatSearchInputRef(ref)
            if (chatSearchOpen()) {
              ref.focus()
            }
          }}
          onChange={(v) => {
            chatSearchQuery.set(v)
            chatSearchActiveIndex.set(0)
            if (v.trim()) {
              chatSearchJumpTick.update((n) => n + 1)
            }
          }}
          onKeyDown={(ev) => {
            if (ev.isComposing) return
            if (ev.key === 'Escape') {
              closeChatSearch()
              return
            }
            if (ev.key === 'Enter' && ev.modifiers.shift) {
              triggerPreviousMatch()
            }
          }}
          onSubmit={triggerNextMatchFromSubmit}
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
          onPress={closeChatSearch}
        />
      </View>
    </If>
  )
}

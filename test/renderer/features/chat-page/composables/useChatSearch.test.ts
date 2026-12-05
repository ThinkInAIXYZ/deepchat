import { computed, nextTick, ref } from 'vue'
import { afterEach, describe, expect, it, vi } from 'vitest'

const chatSearchMocks = vi.hoisted(() => ({
  apply: vi.fn(),
  clear: vi.fn(),
  setActive: vi.fn()
}))

vi.mock('@/lib/chatSearch', () => ({
  applyChatSearchHighlights: chatSearchMocks.apply,
  clearChatSearchHighlights: chatSearchMocks.clear,
  setActiveChatSearchResult: chatSearchMocks.setActive,
  collectChatSearchResults: (
    messages: Array<{ id: string; content: { text: string } }>,
    query: string
  ) =>
    query.trim() && messages[0]?.content.text.includes(query.trim())
      ? [{ messageId: messages[0].id, matchIndex: 0 }]
      : []
}))

import { useChatSearch } from '@/features/chat-page/composables/useChatSearch'
import type { DisplayMessage } from '@/features/chat-page/model/displayMessage'

const createDeferred = () => {
  let resolve!: () => void
  const promise = new Promise<void>((done) => {
    resolve = done
  })
  return { promise, resolve }
}

const createSearch = (waitForNextAnimationFrame: () => Promise<void> = async () => {}) => {
  const root = document.createElement('div')
  root.innerHTML = '<div data-message-id="m1"><p>alpha beta</p></div>'
  const messages = computed(
    () => [{ id: 'm1', content: { text: 'alpha beta' } }] as unknown as DisplayMessage[]
  )

  return useChatSearch({
    messageSearchRoot: ref(root),
    displayMessages: messages,
    visibleDisplayMessages: messages,
    hasWindowEntry: () => true,
    requestChatScroll: () => 1,
    waitForNextAnimationFrame
  })
}

const settleQuery = async (search: ReturnType<typeof createSearch>, query: string) => {
  search.chatSearchQuery.value = query
  await nextTick()
  await vi.advanceTimersByTimeAsync(150)
  await nextTick()
  // The debounced watcher schedules the highlight refresh on the next animation
  // frame; advance the faked rAF timer so the refresh actually runs.
  await vi.advanceTimersByTimeAsync(32)
  await nextTick()
}

describe('useChatSearch', () => {
  afterEach(() => {
    vi.useRealTimers()
    vi.clearAllMocks()
  })

  it('restores the original control after repeated find shortcuts and Escape', async () => {
    const opener = document.createElement('textarea')
    const input = document.createElement('input')
    document.body.append(opener, input)
    opener.focus()
    const search = createSearch()
    search.setChatSearchBarRef({ selectInput: () => input.focus() })
    search.openChatSearch()
    await nextTick()
    search.openChatSearch()
    await nextTick()
    expect(document.activeElement).toBe(input)

    search.handleSearchKeydown(new KeyboardEvent('keydown', { key: 'Escape' }))
    await nextTick()
    expect(document.activeElement).toBe(opener)
    search.disposeChatSearch()
    opener.remove()
    input.remove()
  })

  it('does not restore an active marker after closing while navigation waits for a frame', async () => {
    vi.useFakeTimers()
    const frame = createDeferred()
    const search = createSearch(() => frame.promise)

    search.openChatSearch()
    await settleQuery(search, 'alpha')
    search.goToNextChatSearchMatch()
    await nextTick()

    search.closeChatSearch()
    frame.resolve()
    await nextTick()
    await nextTick()

    expect(chatSearchMocks.setActive).not.toHaveBeenCalled()
    expect(chatSearchMocks.clear).toHaveBeenCalled()
  })
})

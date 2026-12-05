import { describe, expect, it, vi } from 'vitest'
import { mount } from '@vue/test-utils'
import MessageContent from '@/components/message/MessageContent.vue'
import type { DisplayUserMessageInlineBlock } from '@/features/chat-page/model/displayMessage'

vi.mock('@/stores/language', () => ({ useLanguageStore: () => ({ dir: 'ltr' }) }))

import {
  applyChatSearchHighlights,
  collectChatSearchResults,
  clearChatSearchHighlights,
  setActiveChatSearchResult,
  setActiveChatSearchMatch
} from '@/lib/chatSearch'

describe('chatSearch', () => {
  it('uses original Unicode offsets when case folding changes the text length', () => {
    const container = document.createElement('div')
    container.innerHTML = '<div data-message-id="m1"><p>İ hello world</p></div>'

    const [match] = applyChatSearchHighlights(container, 'hello')
    expect(match?.textContent).toBe('hello')
    expect(container.textContent).toBe('İ hello world')
  })

  it('keeps reference labels, search counts and active DOM marks in the same order', () => {
    const blocks: DisplayUserMessageInlineBlock[] = [
      {
        type: 'file-reference',
        filePath: '/repo/src/needle.ts',
        relativePath: 'repo/src/needle.ts'
      },
      {
        type: 'session',
        title: 'needle plan',
        sessionId: 'source',
        projectDir: null,
        tapeIncarnationId: 'inc'
      },
      { type: 'file', fileName: 'needle.png', filePath: '/needle.png' },
      { type: 'text', content: 'last needle' }
    ]
    const message = { id: 'm1', content: { text: '', content: blocks } }
    const wrapper = mount(MessageContent, {
      props: { content: blocks },
      attrs: { 'data-message-id': 'm1', 'data-message-content': 'true' }
    })
    wrapper.element.insertAdjacentHTML(
      'beforeend',
      `
      <button>needle action</button>
      <div data-chat-search-exclude><button><span data-chat-search-text>needle excluded</span></button></div>
      <div contenteditable="true"><button><span data-chat-search-text>needle draft</span></button></div>
    `
    )
    const results = collectChatSearchResults([message], 'needle')
    const marks = applyChatSearchHighlights(wrapper.element, 'needle')
    expect(results).toEqual([0, 1, 2, 3].map((matchIndex) => ({ messageId: 'm1', matchIndex })))
    expect(marks).toHaveLength(4)
    results.forEach((result, index) => {
      expect(setActiveChatSearchResult(wrapper.element, result, { scroll: false })).toBe(
        marks[index]
      )
    })
    expect(collectChatSearchResults([message], 'repo')).toEqual([])
    clearChatSearchHighlights(wrapper.element)
    wrapper.unmount()
  })

  it('highlights case-insensitive matches and activates the selected one', () => {
    const container = document.createElement('div')
    container.innerHTML = `
      <div data-message-content="true">
        <p>Alpha beta ALPHA</p>
        <div><span>gamma</span></div>
        <input value="alpha" />
      </div>
    `

    const scrollIntoView = vi.fn()
    Object.defineProperty(HTMLElement.prototype, 'scrollIntoView', {
      configurable: true,
      value: scrollIntoView
    })

    const matches = applyChatSearchHighlights(container, 'alpha')
    expect(matches).toHaveLength(2)
    expect(container.querySelectorAll('mark[data-chat-search-match="true"]')).toHaveLength(2)

    setActiveChatSearchMatch(matches, 1, { scroll: true, behavior: 'auto' })
    expect(matches[1].dataset.chatSearchActive).toBe('true')
    expect(matches[0].dataset.chatSearchActive).toBeUndefined()
    expect(scrollIntoView).toHaveBeenCalledTimes(1)
  })

  it('highlights newly mounted message rows without rescanning existing rows', async () => {
    vi.useFakeTimers()
    const container = document.createElement('div')
    container.innerHTML = `
      <div data-message-id="m1"><p>alpha</p></div>
      <div data-message-id="m2"><p>alpha</p></div>
    `

    applyChatSearchHighlights(container, 'alpha')
    const existingRow = container.querySelector<HTMLElement>('[data-message-id="m1"]')
    expect(existingRow?.getAttribute('data-chat-search-highlighted-query')).toBe('alpha')

    const existingText = existingRow?.querySelector('p')?.firstChild
    if (!existingText) throw new Error('Expected existing row text')
    existingText.textContent = 'alpha updated without remounting'

    const nextRow = document.createElement('div')
    nextRow.dataset.messageId = 'm3'
    nextRow.innerHTML = '<p>alpha newly mounted</p>'
    container.appendChild(nextRow)

    applyChatSearchHighlights(container, 'alpha')
    await vi.advanceTimersByTimeAsync(20)

    expect(existingRow?.querySelectorAll('mark')).toHaveLength(1)
    expect(nextRow.querySelectorAll('mark')).toHaveLength(1)
  })

  it('counts message matches from data and activates the matching rendered row only', () => {
    const results = collectChatSearchResults(
      [
        { id: 'm1', content: { text: 'alpha beta alpha' } },
        {
          id: 'm2',
          content: [{ type: 'content', content: 'gamma alpha' }]
        },
        {
          id: 'm3',
          content: [
            {
              type: 'tool_call',
              tool_call: {
                name: 'search',
                params: '{"query":"alpha"}',
                response: 'tool alpha result'
              }
            }
          ]
        }
      ],
      'alpha'
    )
    expect(results).toEqual([
      { messageId: 'm1', matchIndex: 0 },
      { messageId: 'm1', matchIndex: 1 },
      { messageId: 'm2', matchIndex: 0 }
    ])

    const container = document.createElement('div')
    container.innerHTML = `
      <div data-message-id="m2">
        <p>gamma alpha</p>
      </div>
      <div data-message-id="m3">
        <button>search alpha</button>
        <div aria-hidden="true">tool alpha result</div>
      </div>
    `
    applyChatSearchHighlights(container, 'alpha')

    expect(container.querySelectorAll('mark[data-chat-search-match="true"]')).toHaveLength(1)
    expect(setActiveChatSearchResult(container, results[0], { scroll: false })).toBeNull()
    const active = setActiveChatSearchResult(container, results[2], { scroll: false })

    expect(active?.textContent).toBe('alpha')
    expect(active?.dataset.chatSearchActive).toBe('true')
  })

  it('indexes user message text exactly as the rendered body exposes it', () => {
    const results = collectChatSearchResults(
      [
        {
          id: 'm1',
          content: {
            text: 'raw alpha',
            files: [],
            links: [],
            search: false,
            think: false,
            activeSkills: ['standalone alpha'],
            content: [
              { type: 'text', content: 'visible ' },
              { type: 'mention', category: 'prompts', id: 'alpha-prompt', content: 'raw mention' },
              { type: 'code', content: 'alpha code', language: 'text' }
            ]
          }
        },
        {
          id: 'm2',
          content: {
            text: 'before after',
            files: [],
            links: [],
            search: false,
            think: false,
            inlineItems: [{ type: 'skill', offset: 7, skillName: 'alpha-skill' }]
          }
        }
      ],
      'alpha'
    )

    expect(results).toEqual([
      { messageId: 'm1', matchIndex: 0 },
      { messageId: 'm1', matchIndex: 1 },
      { messageId: 'm2', matchIndex: 0 }
    ])
  })
})

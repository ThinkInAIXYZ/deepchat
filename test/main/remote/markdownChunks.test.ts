import { describe, expect, it } from 'vitest'
import { chunkFeishuText } from '@/remote/channels/feishu/feishuClient'
import { deferPartialClosingFence } from '@/remote/channels/markdownChunks'
import { convertMarkdownToTelegramHtml } from '@/remote/channels/telegram/telegramMarkdown'
import { chunkTelegramText } from '@/remote/channels/telegram/telegramOutbound'

const fence = '```'
const code = Array.from({ length: 12 }, (_, index) => `    self.__value_${index}__ = ${index}`)
const reply = ['Intro', `${fence}python`, ...code, fence, 'That is **all**.'].join('\n')

describe.each([
  ['Telegram', chunkTelegramText],
  ['Feishu', chunkFeishuText]
])('splitting a long reply for %s', (_channel, chunkText) => {
  it('closes a code block at the end of a message and opens it again in the next', () => {
    const chunks = chunkText(reply, 150)

    expect(chunks.length).toBeGreaterThan(2)
    expect(chunks.every((chunk) => chunk.length <= 150)).toBe(true)
    const blocks = chunks.map((chunk) => /^```python\n([^`]*)\n```$/m.exec(chunk)?.[1])
    expect(blocks.join('\n')).toBe(code.join('\n'))
    expect(chunks.at(-1)?.endsWith(`\n${fence}\nThat is **all**.`)).toBe(true)
  })

  it('does not cut an emoji in half', () => {
    const text = `a${'😀'.repeat(200)}`
    const chunks = chunkText(text, 150)

    expect(chunks.length).toBeGreaterThan(1)
    expect(chunks.join('')).toBe(text)
    expect(chunks.every((part) => part.isWellFormed())).toBe(true)
  })

  it('moves a block to the next message if only its opening line fits', () => {
    const intro = 'a'.repeat(80)
    const block = `${fence}js\n${'b'.repeat(60)}\n${fence}`

    expect(chunkText(`${intro}\n${block}`, 100)).toEqual([intro, block])
  })

  it('does not leave an empty block if only the closing fence is left', () => {
    const block = `${fence}\n${'a'.repeat(90)}\n${fence}`
    expect(chunkText(`${block}\nafter`, 100)).toEqual([block, 'after'])
  })

  it('does not change earlier messages while a reply is streamed', () => {
    let previous: string[] = []
    for (let length = 1; length <= reply.length; length += 1) {
      const chunks = deferPartialClosingFence(
        chunkText(reply.slice(0, length), 150),
        previous.length
      )
      expect(chunks.length).toBeGreaterThanOrEqual(previous.length)
      expect(chunks.slice(0, previous.length - 1)).toEqual(previous.slice(0, -1))
      previous = chunks
    }
  })

  it('does not cut an emoji in half', () => {
    const text = `a${'😀'.repeat(200)}`
    const chunks = chunkText(text, 150)

    expect(chunks.length).toBeGreaterThan(1)
    expect(chunks.join('')).toBe(text)
    expect(chunks.every((part) => part.isWellFormed())).toBe(true)
  })

  it('keeps literal backticks at the end of a finished reply', () => {
    const open = '`'.repeat(4)
    const code = 'a'.repeat(4085)
    const text = `${open}\n${code}\n\n\n\n${fence}`

    expect(text).toHaveLength(4097)
    expect(chunkText(text, 4096)).toEqual([`${open}\n${code}\n${open}`, `${open}\n\n\n\n${fence}`])
    expect(chunkText(`${text}\``, 4096)).toEqual([`${open}\n${code}\n${open}`])
  })
})

it('renders every part of a split code block as code in Telegram', () => {
  const messages = chunkTelegramText(reply, 150).map(convertMarkdownToTelegramHtml)

  expect(messages.join('\n')).not.toContain('<b>value_')
  expect(messages.at(-1)).toMatch(/<\/code><\/pre>\nThat is <b>all<\/b>\.$/)
})

it('defers only an unsent message that a complete closing fence would remove', () => {
  const block = '````\ncode\n````'

  expect(deferPartialClosingFence([block, '````\n\n```'], 1)).toEqual([block])
  expect(deferPartialClosingFence([block, '````\n\n```'], 2)).toHaveLength(2)
  expect(deferPartialClosingFence([block, '````\n```js'], 1)).toHaveLength(2)
  expect(deferPartialClosingFence(['````\ncode\n```'], 0)).toHaveLength(1)
})

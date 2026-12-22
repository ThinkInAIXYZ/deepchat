import { describe, expect, it } from 'vitest'
import { convertMarkdownToTelegramHtml } from '@/remote/channels/telegram/telegramMarkdown'

describe('convertMarkdownToTelegramHtml', () => {
  it('escapes HTML-sensitive characters in plain text', () => {
    expect(convertMarkdownToTelegramHtml('1 < 2 & 3 > 0')).toBe('1 &lt; 2 &amp; 3 &gt; 0')
  })

  it('renders GFM pipe tables as preformatted fixed-width text', () => {
    const input = '| Name | Value |\n| --- | ---: |\n| Alpha | 1 |\n| Beta | 22 |'
    expect(convertMarkdownToTelegramHtml(input)).toBe(
      '<pre>Name  | Value\n------|------\nAlpha | 1\nBeta  | 22</pre>'
    )
  })

  it('groups consecutive blockquote lines into a single <blockquote>', () => {
    expect(convertMarkdownToTelegramHtml('> first\n> second\nplain')).toBe(
      '<blockquote>\nfirst\nsecond\n</blockquote>\nplain'
    )
  })
  it('does not apply emphasis inside a link URL', () => {
    expect(
      convertMarkdownToTelegramHtml('[**init**](https://example.com/requests/__init__.py)')
    ).toBe('<a href="https://example.com/requests/__init__.py"><b>init</b></a>')
  })

  it('keeps balanced parentheses in a link URL', () => {
    expect(
      convertMarkdownToTelegramHtml(
        '([Python](https://en.wikipedia.org/wiki/Python_(programming_language)))'
      )
    ).toBe('(<a href="https://en.wikipedia.org/wiki/Python_(programming_language)">Python</a>)')
  })

  it('leaves literal text that looks like a URL placeholder untouched', () => {
    const literal = '\u2063LU\u20630\u2063'
    expect(convertMarkdownToTelegramHtml(`${literal} [a ${literal}](https://example.org)`)).toBe(
      `${literal} <a href="https://example.org">a ${literal}</a>`
    )
  })
})

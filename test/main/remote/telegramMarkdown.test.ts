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

  it('accepts a closing pipe without an opening pipe', () => {
    const input = 'Item | Qty |\n--- | --- |\nTea | 3 |'
    expect(convertMarkdownToTelegramHtml(input)).toBe('<pre>Item | Qty\n-----|----\nTea  | 3</pre>')
  })

  it('keeps escaped pipes in their GFM table cell', () => {
    const input = '| Today | Qty |\n| --- | --- |\n| Coffee\\|tea | 10 |\n| Sleep | 2 |'
    expect(convertMarkdownToTelegramHtml(input)).toBe(
      '<pre>Today      | Qty\n-----------|----\nCoffee|tea | 10\nSleep      | 2</pre>'
    )
  })

  it('keeps an escaped pipe at the end of a row without a closing pipe', () => {
    const input = '| Today | Tally |\n| --- | --- |\n| Coffee | \\|\\|\\|'
    expect(convertMarkdownToTelegramHtml(input)).toBe(
      '<pre>Today  | Tally\n-------|------\nCoffee | |||</pre>'
    )
  })

  it('pads a body row with one cell and keeps the rows after it', () => {
    const input = '| Today | Qty |\n| --- | --- |\nCoffee \\| tea\n| Sleep | 2 |'
    expect(convertMarkdownToTelegramHtml(input)).toBe(
      '<pre>Today        | Qty\n-------------|----\nCoffee | tea |\nSleep        | 2</pre>'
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

  it('renders a fenced block nested in a list item as code', () => {
    const input =
      '1. Run it:\n\n   ```python\n   def __init__(self):\n     return a * b * c\n   ```\n2. Done'
    expect(convertMarkdownToTelegramHtml(input)).toBe(
      '1. Run it:\n\n<pre><code class="language-python">def __init__(self):\n  return a * b * c</code></pre>\n2. Done'
    )
  })

  it('keeps shorter fences inside a longer fence as code', () => {
    const input = '````markdown\n# Title\n```sh\nls\n```\n````\nafter'
    expect(convertMarkdownToTelegramHtml(input)).toBe(
      '<pre><code class="language-markdown"># Title\n```sh\nls\n```</code></pre>\nafter'
    )
  })

  it('renders an indented block that is still streaming as code', () => {
    expect(convertMarkdownToTelegramHtml('- Step\n  ```js\n  const __a__ = 1')).toBe(
      '• Step\n<pre><code class="language-js">const __a__ = 1</code></pre>'
    )
  })

  it('keeps a complete inner fence while the longer outer fence is unclosed', () => {
    expect(convertMarkdownToTelegramHtml('````markdown\n```sh\nls\n```')).toBe(
      '<pre><code class="language-markdown">```sh\nls\n```</code></pre>'
    )
  })

  it('does not close a block at a fence indented four spaces deeper', () => {
    const body = 'foo\n    ```\n__init__\n- list\n> quote\n| a | b |\n| --- | --- |\n| 1 | 2 |'
    expect(convertMarkdownToTelegramHtml(`\`\`\`text\n${body}\n\`\`\`\nafter`)).toBe(
      `<pre><code class="language-text">${body.replace('>', '&gt;')}</code></pre>\nafter`
    )
  })

  it('ends an empty block at its closing fence', () => {
    expect(convertMarkdownToTelegramHtml('   ```python\n   ```\n**after**')).toBe(
      '<pre><code class="language-python"></code></pre>\n<b>after</b>'
    )
  })

  it('renders an opening fence at the end of the text as an empty block', () => {
    expect(convertMarkdownToTelegramHtml('Run:\n```sh')).toBe(
      'Run:\n<pre><code class="language-sh"></code></pre>'
    )
  })

  it.each(['```', '```sh', '\n```', '```\n', '```ts\n', '```\n \n', '```sh\n```', '```\n```\n```'])(
    'does not turn %j into an empty message',
    (text) => {
      expect(convertMarkdownToTelegramHtml(text)).toBe(text)
    }
  )

  it('renders YAML in a tab-indented block with its spaces', () => {
    const input = '- Example\n\t```yaml\n\troot:\n\t    child: true\n\t```'
    expect(convertMarkdownToTelegramHtml(input)).toBe(
      '• Example\n<pre><code class="language-yaml">root:\n    child: true</code></pre>'
    )
  })

  it.each([
    ['a tab after a two-space fence', '  ', '  if x:\n\tpass', 'if x:\n  pass'],
    ['two tabs after a two-space fence', '  ', '\tif x:\n\t\tpass', '  if x:\n      pass'],
    ['spaces after a tab fence', '\t', '    if x:\n        pass', 'if x:\n    pass'],
    ['a tab after spaces', '   ', '   if x:\n  \t\tpass', 'if x:\n     pass'],
    [
      'tabs and spaces after a two-space fence',
      '  ',
      '\tif x:\n\t\tpass\n        done()',
      '  if x:\n      pass\n      done()'
    ],
    [
      'spaces with and without the tab of a tab fence',
      '\t',
      '\tif True:\n\t    print(1)\n        print(2)',
      'if True:\n    print(1)\n    print(2)'
    ],
    ['tabs after a tab fence', '\t', '\tall:\n\t\tmake', 'all:\n\tmake'],
    ['tabs after a fence at the line start', '', 'if x:\n\tpass', 'if x:\n\tpass']
  ])('keeps the nesting of code with %s', (_case, indent, code, body) => {
    const input = `- Example\n${indent}\`\`\`python\n${code}\n${indent}\`\`\``
    expect(convertMarkdownToTelegramHtml(input)).toBe(
      `• Example\n<pre><code class="language-python">${body}</code></pre>`
    )
  })

  it('measures tabs in fence indentation at tab stops', () => {
    const input = '   \t```text\n        ```\n__init__\n    ```\n__after__'
    expect(convertMarkdownToTelegramHtml(input)).toBe(
      '<pre><code class="language-text">    ```\n__init__</code></pre>\n<b>after</b>'
    )
  })
})

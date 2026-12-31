import { describe, expect, it } from 'vitest'
import { chunkFeishuText } from '@/remote/channels/feishu/feishuClient'
import { optimizeMarkdownForFeishu } from '@/remote/channels/feishu/feishuMarkdown'
import { FEISHU_OUTBOUND_TEXT_LIMIT } from '@/remote/types'

describe('optimizeMarkdownForFeishu code blocks', () => {
  const snippets = ['echo $$', "x=$'a'", "perl -pe 's/a/$&$&/'", 'echo $`', 'echo $1 $<n>']

  for (const cardVersion of [1, 2]) {
    it.each(snippets)(`keeps "%s" unchanged in a fenced block (card v${cardVersion})`, (code) => {
      const text = `# Title\n\n\`\`\`bash\n${code}\n\`\`\`\n`
      const result = optimizeMarkdownForFeishu(text, cardVersion)
      expect(result).toContain(`\`\`\`bash\n${code}\n\`\`\``)
    })
  }
})

describe('optimizeMarkdownForFeishu headings', () => {
  it('keeps heading sizes when only a code block has a # line', () => {
    const text = '#### Setup\n\n```bash\n# install deps\nnpm i\n```\n\n#### Run'
    expect(optimizeMarkdownForFeishu(text)).toBe(text)
  })

  it('still sees a heading that follows an empty code block', () => {
    const text = '```\n```\n\n# Real\n\n```js\nx\n```\n\n#### Sub'
    expect(optimizeMarkdownForFeishu(text)).toContain('\n##### Sub')
  })

  it.each(['````', '```  ', ' ```', '   ```'])(
    'still sees a heading after a block closed by "%s"',
    (closing) => {
      const text = `\`\`\`\nx\n${closing}\n\n# Real\n\n\`\`\`js\ny\n\`\`\`\n\n#### Sub`
      expect(optimizeMarkdownForFeishu(text)).toContain('\n##### Sub')
    }
  )

  it('still sees a heading after an indented block with a longer fence inside', () => {
    const text = '  ```text\n````js\nexample\n  ```\n\n# Real\n\n````js\ny\n````\n\n#### Sub'
    expect(optimizeMarkdownForFeishu(text)).toContain('\n##### Sub')
  })

  it('does not open a block on a fence line with a backtick in its info string', () => {
    const text = '```a`b\n\n# Real\n\n```js\nx\n```\n\n#### Sub'
    expect(optimizeMarkdownForFeishu(text)).toContain('\n##### Sub')
  })
})

describe('optimizeMarkdownForFeishu images', () => {
  const image = '![x](https://example.org/x)'
  const fence = '```'

  it.each([
    ['a fenced block', `${fence}md\n# Readme\n${image}\n${fence}`],
    ['an unclosed block', `${fence}md\n${image}`],
    [
      'a longer fence around a shorter one',
      `${fence}\`md\n${fence}\n${image}\n${fence}\n${fence}\``
    ],
    ['a block after a paragraph with a tag', `a <b>c</b>\n\n${fence}md\n${image}\n${fence}`],
    ['a block after a list', `- a\n\n${fence}md\n${image}\n${fence}`],
    ['inline code after a link', `See [a](https://example.org) and \`${image}\``],
    [
      'a block that contains a four-space-indented fence',
      `${fence}\n    ${fence}\n${image}\n${fence}`
    ],
    ['inline code', `Write \`${image}\` here`],
    ['inline code after a literal "![" in code', `Type \`![\` ](url) \`${image}\``],
    ['inline code with double backticks', `Write \`\`a \` ${image}\`\` here`]
  ])('keeps image syntax in %s', (_where, text) => {
    expect(optimizeMarkdownForFeishu(text)).toContain(text)
  })

  it.each([
    ['after a literal "![" in inline code', `Type \`![\` and ${image}`],
    ['with inline code in its text', '![a `b` c](https://example.org/x)', '](https'],
    ['in plain text', `before ${image} after`],
    [
      'after an indented closing fence',
      `${fence}md\nx\n  ${fence}\n${image}\n${fence}js\ny\n${fence}`
    ],
    [
      'after a less indented closing fence',
      `   ${fence}\nx\n${fence}\n${image}\n${fence}\ny\n${fence}`
    ],
    ['after a longer closing fence', `${fence}\nx\n${fence}\`\n${image}\n${fence}\ny\n${fence}`],
    [
      'after a closing fence with spaces',
      `${fence}\nx\n${fence}  \n${image}\n${fence}\ny\n${fence}`
    ],
    ['after an empty block', `${fence}\n${fence}\n${image}\n${fence}\ny\n${fence}`],
    ['after a block that starts on the list marker', `- ${fence}\n  x\n  ${fence}\n\n${image}`],
    ['after a list item with an unclosed block', `- ${fence}\n  x\n\n${image}`],
    ['after a line that is not a fence', `${fence}a\`b\n\n${image}\n\n${fence}`],
    ['between escaped backticks', `\\\`outside ${image} \\\``],
    ['between unequal backtick runs', `\`\`oops ${image}\``],
    ['after a stray backtick on the line before', `\` a\n\`\`b \` ${image}\`\``],
    ['after an outdented fence in a list', `- ${fence}\n  x\n${fence}\n${fence}\n${image}`],
    ['after a list item continued without indentation', `- a\nb\n  ${fence}\n> ${image}`],
    ['after a backtick in an HTML comment', `a <!-- \` --> ${image} \``],
    ['after a backtick in an HTML tag', `<a title="\`">x</a> ${image} \``],
    ['after a fence in an HTML block', `<div>\n  ${fence}\n${image}\n  ${fence}\n</div>`],
    ['after a fence in an HTML comment', `<!--\n\n${fence}\n-->\n${image}`],
    ['after a fence behind a non-breaking space', `a\n\n\u00a0${fence}md\n\n${image}\n\n${fence}`],
    ['after a number that does not start a list', `a\n2. ${fence}md\n   ${image}`],
    ['after inline code that spans lines', `\`a\nb\` ${image} \`c\``]
  ])('removes an image %s', (_where, text, removed = image) => {
    expect(optimizeMarkdownForFeishu(text)).not.toContain(removed)
  })

  it('leaves a fenced block inside malformed image syntax unchanged', () => {
    const text = `Type ![\n\n${fence}js\nconst a = []\n${fence}\n\nthen ](url)`
    expect(optimizeMarkdownForFeishu(text)).toBe(text)
  })

  it.each([
    [
      'after a blank line',
      `Start with \`![\` and then add the alt text.\n\n${fence}md\n${image}\n${fence}`
    ],
    ['on the next line', `Start with \`![\`:\n${fence}md\n${image}\n${fence}`],
    ['before the end of the syntax', `Type ![\n${fence}js\na\n${fence}\n](url)`]
  ])('does not match image syntax across a code block %s', (_where, text) => {
    expect(optimizeMarkdownForFeishu(text, 1)).toBe(text)
  })

  it.each([
    ['in a link target', `[a](\`) ${image} \``],
    ['in a URL', `https://example.org/\` ${image} \``],
    ['in table cells', `| a | b |\n| - | - |\n| \`a | b\` \`${image}\` |`]
  ])('removes an image after a backtick %s', (_where, text) => {
    expect(optimizeMarkdownForFeishu(text)).not.toContain(image)
  })

  it('handles a stray "![" before inline code as before', () => {
    const text = `a ![ b\n\`${image}\` c\n${image} d`
    expect(optimizeMarkdownForFeishu(text)).toBe('a ` c\n d')
  })

  it('checks the code again after removing an image', () => {
    const text = `${image}${fence}\n\n${fence}\n${image}\n${fence}`
    expect(optimizeMarkdownForFeishu(text)).not.toContain('![')
  })

  it.each([
    ['Feishu images', 'img_v2_inner', 'img_v2_outer'],
    ['a Feishu image in an external one', 'img_v2_inner', 'https://example.org/y']
  ])('does not change nested images: %s', (_which, inner, outer) => {
    const text = `![outer ![inner](${inner}) end](${outer})`
    expect(optimizeMarkdownForFeishu(text)).toBe(text)
  })

  it('removes the inner image and its opening from nested external images', () => {
    const levels = 16_000
    const text = '!['.repeat(levels) + 'x' + '](u)'.repeat(levels)
    expect(optimizeMarkdownForFeishu(text)).toBe('](u)'.repeat(levels - 1))
  })

  it.each([
    ['"]" in inline code', '![a`]`'],
    ['no "]"', '!['],
    ['no end of the target', '![a](']
  ])('reads a long run of "![" with %s in linear time', (_what, part) => {
    const text = part.repeat(64_000)
    const start = performance.now()
    expect(optimizeMarkdownForFeishu(text)).toBe(text)
    expect(performance.now() - start).toBeLessThan(1_000)
  })

  it('keeps an image in code only if the text fits into one message', () => {
    const build = (length: number) => {
      const rest = `${fence}md\n\n${image}\n${fence}`
      return rest.replace('\n', `\n${'a'.repeat(length - rest.length)}`)
    }
    const fitting = build(FEISHU_OUTBOUND_TEXT_LIMIT - 4)
    expect(chunkFeishuText(optimizeMarkdownForFeishu(fitting))).toEqual([fitting])

    for (const length of [FEISHU_OUTBOUND_TEXT_LIMIT + 1, FEISHU_OUTBOUND_TEXT_LIMIT * 2]) {
      const messages = chunkFeishuText(optimizeMarkdownForFeishu(build(length)))
      expect(messages.join('\n')).not.toContain('![')
    }
  })

  it('keeps Feishu image keys', () => {
    expect(optimizeMarkdownForFeishu('![ok](img_v2_1)')).toBe('![ok](img_v2_1)')
  })
})

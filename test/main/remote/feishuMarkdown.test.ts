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
    ['a block in a list item', `1. Add:\n\n   ${fence}md\n   ${image}\n   ${fence}`],
    ['an indented block with unindented text', `  ${fence}md\n${image}\n  ${fence}`],
    ['a block in a second list item', `1. a\n2. ${fence}md\n   ${image}\n   ${fence}`],
    ['a block after a paragraph with a tag', `a <b>c</b>\n\n${fence}md\n${image}\n${fence}`],
    ['a block that starts on the list marker', `- ${fence}md\n  ${image}\n  ${fence}`],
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
    [
      'around an image in inline code',
      `![a \`${image}\` b](https://example.org/y)`,
      '](https://example.org/y)'
    ],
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
    ['on the next line', `Start with \`![\`:\n  ${fence}md\n  ${image}\n  ${fence}`],
    ['before the end of the syntax', `Type ![\n  ${fence}js\n  a\n  ${fence}\n](url)`]
  ])('does not match image syntax across a code block %s', (_where, text) => {
    expect(optimizeMarkdownForFeishu(text).trim()).toBe(text)
  })

  it('keeps the text between a stray "![" and an image', () => {
    const text = `a ![ b\n\`${image}\` c\n${image}`
    expect(optimizeMarkdownForFeishu(text)).toBe(`a ![ b\n\`${image}\` c\n`)
  })

  it('removes nested images', () => {
    expect(optimizeMarkdownForFeishu(`a ![b ${image} c](https://example.org/y) d`)).toBe('a  d')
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

  it('removes an invalid image around a Feishu image', () => {
    const text = 'a ![b ![ok](img_v2_1) c](https://example.org/y) d'
    expect(optimizeMarkdownForFeishu(text)).toBe('a  d')
  })

  it('keeps Feishu image keys', () => {
    expect(optimizeMarkdownForFeishu('![ok](img_v2_1)')).toBe('![ok](img_v2_1)')
  })
})

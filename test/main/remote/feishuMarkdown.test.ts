import { describe, expect, it } from 'vitest'
import { optimizeMarkdownForFeishu } from '@/remote/channels/feishu/feishuMarkdown'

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
  const image = '![logo](https://example.com/logo.png)'

  it('removes images that are not Feishu image keys', () => {
    expect(optimizeMarkdownForFeishu(`before ${image} after ![ok](img_v2_1)`)).toBe(
      'before  after ![ok](img_v2_1)'
    )
  })

  it.each([
    [
      'a closing fence with trailing spaces',
      `\`\`\`text\nx\n\`\`\`  \n${image}\n\`\`\`text\ny\n\`\`\``
    ],
    ['a longer closing fence', `\`\`\`text\nx\n\`\`\`\`\n${image}\n\`\`\`text\ny\n\`\`\``],
    ['unequal backtick runs', `\`\`oops ${image}\``]
  ])('removes an image after %s', (_where, text) => {
    expect(optimizeMarkdownForFeishu(text)).not.toContain(image)
  })

  it.each([
    ['a fenced block', `\`\`\`markdown\n# Readme\n${image}\n\`\`\``],
    ['a fenced block in a list item', `   \`\`\`markdown\n   ${image}\n   \`\`\``],
    ['a block that contains an indented fence', `\`\`\`text\n    \`\`\`\n${image}\n\`\`\``],
    ['inline code with double backticks', `Write \`\`a \` ${image}\`\` here`],
    ['inline code', `Write \`${image}\` in the readme`]
  ])('keeps image syntax in %s', (_where, text) => {
    expect(optimizeMarkdownForFeishu(text)).toContain(text)
  })
})

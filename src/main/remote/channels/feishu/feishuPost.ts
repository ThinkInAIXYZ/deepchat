import { getMarkdownCodeFence } from '@/file/adapters/markdownFence'

type FeishuPostElement = Record<string, unknown>

export interface FeishuPostContent {
  title: string
  text: string
  imageKeys: string[]
}

const asText = (value: unknown): string => (typeof value === 'string' ? value : '')

const isElement = (value: unknown): value is FeishuPostElement =>
  Boolean(value) && typeof value === 'object'

const renderCodeBlock = (element: FeishuPostElement): string => {
  const code = asText(element.text).replace(/\n$/, '')
  const fence = getMarkdownCodeFence(code)
  return `\n${fence}${asText(element.language).toLowerCase()}\n${code}\n${fence}\n`
}

const renderElement = (element: FeishuPostElement): string => {
  const text = asText(element.text)
  switch (element.tag) {
    case 'a': {
      const href = asText(element.href)
      return href && text && text !== href ? `[${text}](${href})` : href || text
    }
    case 'at': {
      // Usually the same placeholder as in text messages, for example "@_user_1"
      const userId = asText(element.user_id)
      return userId.startsWith('@') ? userId : `@${asText(element.user_name) || userId}`
    }
    case 'code_block':
      return renderCodeBlock(element)
    case 'emotion':
      return `[${asText(element.emoji_type)}]`
    case 'hr':
      return '---'
    default:
      return text
  }
}

// Reads a rich text ("post") message: a title and rows of elements
export const parseFeishuPost = (content: Record<string, unknown>): FeishuPostContent => {
  const lines: string[] = []
  const imageKeys: string[] = []

  for (const row of Array.isArray(content.content) ? content.content : []) {
    const elements: FeishuPostElement[] = Array.isArray(row) ? row.filter(isElement) : []
    const images = elements.filter((element) => element.tag === 'img')
    imageKeys.push(...images.map((image) => asText(image.image_key)).filter(Boolean))

    // An empty row is a blank line, a row of images is not
    if (images.length === 0 || images.length < elements.length) {
      lines.push(
        elements
          .map(renderElement)
          .join('')
          .replace(/^\n|\n$/g, '')
      )
    }
  }

  return {
    title: asText(content.title).trim(),
    text: lines.join('\n').trim(),
    imageKeys
  }
}

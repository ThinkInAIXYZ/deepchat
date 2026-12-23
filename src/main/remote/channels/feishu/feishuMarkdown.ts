import { FEISHU_OUTBOUND_TEXT_LIMIT } from '../../types'

const IMAGE_RE = /!\[([^\]]*)\]\(([^)\s]+)\)/g

// Outside code, these can make a later backtick part of a link, URL, tag or escape.
const UNCLEAR_INLINE_RE = /[<\\]|\]\(|\]:|:\/\/|www\./
const SIMPLE_LINK_RE = /\]\([^()\s<\\]*\)/g

// Blanks out fenced blocks that start at the line start, and inline code within one line. Anything
// less clear is not treated as code: inline code up to the next blank line, blocks up to the end.
function maskCode(text: string): string {
  if (text.includes('\r')) return text
  let closingFence: RegExp | null = null
  let isBlockClear = true
  let isInlineClear = true

  const maskInlineCode = (line: string): string => {
    const parts = line.split(/(`+)/)
    let index = 0
    while (isInlineClear) {
      isInlineClear = !UNCLEAR_INLINE_RE.test(parts[index].replace(SIMPLE_LINK_RE, ''))
      if (!isInlineClear || index === parts.length - 1) break
      const end = parts.indexOf(parts[index + 1], index + 2)
      // A pipe could end a table cell, and the inline code with it.
      isInlineClear = end !== -1 && !parts.slice(index + 2, end).some((part) => part.includes('|'))
      if (!isInlineClear) break
      for (let i = index + 2; i < end; i += 1) parts[i] = 'x'.repeat(parts[i].length)
      index = end + 1
    }
    return parts.join('')
  }

  return text
    .split('\n')
    .map((line) => {
      if (!isBlockClear) return line
      if (closingFence) {
        if (closingFence.test(line)) closingFence = null
        return ']'.repeat(line.length) // image syntax cannot run across this
      }

      const fence = line.match(/^(`{3,})[^`]*$/)?.[1]
      if (fence) {
        closingFence = new RegExp(`^ {0,3}${fence}\`*[ \\t]*$`)
        isInlineClear = true
        return ']'.repeat(line.length)
      }

      // Any other fence, or an HTML block, may change how the following lines are read.
      isBlockClear = !/```|~~~|^[\s>*+\-\d.)]*</.test(line)
      if (!isBlockClear) return line
      if (/^[ \t]*$/.test(line)) isInlineClear = true
      return maskInlineCode(line)
    })
    .join('\n')
}

// Returns null if a match runs through code, as after a stray `![`.
function removeInvalidImages(text: string, masked: string): string | null {
  let result = ''
  let end = 0
  for (const match of masked.matchAll(IMAGE_RE)) {
    if (match[2].startsWith('img_')) continue
    const start = match.index
    if (!text.startsWith(match[0], start)) return null
    result += text.slice(end, start)
    end = start + match[0].length
  }
  return result + text.slice(end)
}

function stripInvalidImageKeys(text: string): string {
  if (!text.includes('![')) return text
  const result = removeInvalidImages(text, maskCode(text))
  // Longer text is split without regard to code, and removing an image can change what is code.
  const keepsCode =
    result !== null &&
    result.trim().length <= FEISHU_OUTBOUND_TEXT_LIMIT &&
    (result === text || removeInvalidImages(result, maskCode(result)) === result)
  if (keepsCode) return result
  return text.replace(IMAGE_RE, (match, _alt, target: string) =>
    target.startsWith('img_') ? match : ''
  )
}

function optimizeMarkdownStyleCore(text: string, cardVersion = 2): string {
  const MARK = '___CB_'
  const codeBlocks: string[] = []

  let r = text.replace(/(^|\n)(`{3,})([^\n]*)\n[\s\S]*?\n\2(?=\n|$)/g, (m, prefix = '') => {
    const block = m.slice(String(prefix).length)
    return `${prefix}${MARK}${codeBlocks.push(block) - 1}___`
  })

  const hasH1toH3 = /^#{1,3} /m.test(text)
  if (hasH1toH3) {
    r = r.replace(/^#{2,6} (.+)$/gm, '##### $1')
    r = r.replace(/^# (.+)$/gm, '#### $1')
  }

  if (cardVersion >= 2) {
    r = r.replace(/^(#{4,5} .+)\n{1,2}(#{4,5} )/gm, '$1\n\n$2')

    r = r.replace(/^([^|\n].*)\n(\|.+\|)/gm, '$1\n\n$2')
    r = r.replace(/\n\n((?:\|.+\|[^\S\n]*\n?)+)/g, '\n\n\n$1')
    r = r.replace(/((?:^\|.+\|[^\S\n]*\n?)+)/gm, (m, _table: string, offset: number) => {
      const after = r.slice(offset + m.length).replace(/^\n+/, '')
      if (!after || /^(---|#{4,5} |\*\*)/.test(after)) return m
      return m + '\n\n'
    })
    r = r.replace(/^((?!#{4,5} )(?!\*\*).+)\n\n\n(\|)/gm, '$1\n\n$2')
    r = r.replace(/^(\*\*.+)\n\n\n(\|)/gm, '$1\n\n$2')
    r = r.replace(/(\|[^\n]*\n)\n\n((?!#{4,5} )(?!\*\*))/gm, '$1\n$2')

    codeBlocks.forEach((block, i) => {
      r = r.replace(`${MARK}${i}___`, () => `\n\n${block}\n\n`)
    })
  } else {
    codeBlocks.forEach((block, i) => {
      r = r.replace(`${MARK}${i}___`, () => block)
    })
  }

  r = r.replace(/\n{3,}/g, '\n\n')

  return r
}

export function optimizeMarkdownForFeishu(text: string, cardVersion = 2): string {
  try {
    let r = optimizeMarkdownStyleCore(text, cardVersion)
    r = stripInvalidImageKeys(r)
    return r
  } catch {
    return text
  }
}

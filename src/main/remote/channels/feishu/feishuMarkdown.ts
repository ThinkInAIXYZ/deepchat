import { FEISHU_OUTBOUND_TEXT_LIMIT } from '../../types'

// The text in brackets stops at a blank line, as an image cannot span paragraphs, and at another
// "![", as only the last one before the target opens the image
const IMAGE_RE = /!\[(?:(?!\n[^\S\n]*\n|!\[)[^\]])*\]\(([^)\s]+)\)/g

const LIST_MARKER_RE = /^([-+*]|\d{1,9}[.)])( +(?=\S)|$)/
const THEMATIC_BREAK_RE = /^([-*_])(?: *\1){2,}$/
const OPENING_FENCE_RE = /^(?:(`{3,})[^`]*|(~{3,}).*)$/
const CLOSING_FENCE_RE = /^(?:`{3,}|~{3,})$/
const HEADING_RE = /^#{1,6}(?: |$)/
const HTML_RE = /^<[a-z/!?]/i
// HTML blocks that a blank line does not end
const LONG_HTML_RE = /^<(?:[!?]|(?:pre|script|style|textarea)(?![\w-]))/i

type TextRange = { start: number; end: number; isBlock?: boolean }

function startsBlock(content: string): boolean {
  return (
    content.startsWith('>') ||
    [LIST_MARKER_RE, THEMATIC_BREAK_RE, OPENING_FENCE_RE, HEADING_RE].some((re) => re.test(content))
  )
}

function expandTabs(line: string): string {
  let expanded = ''
  for (const char of line) {
    expanded += char === '\t' ? ' '.repeat(4 - (expanded.length % 4)) : char
  }
  return expanded
}

// `unpaired` holds the lengths of backtick runs left open earlier in the paragraph. If one may pair
// with a run on this line, no span on the line is trusted to be code. A tag may hold backticks of
// its own, so nothing after it in the paragraph is trusted either; `unpaired` then holds 0.
function findInlineCode(line: string, unpaired: Set<number>): TextRange[] {
  if (unpaired.has(0)) return []
  const isAmbiguous = (line.match(/`+/g) ?? []).some((run) => unpaired.has(run.length))
  const ranges: TextRange[] = []
  let index = 0
  while (index < line.length) {
    if (HTML_RE.test(line.slice(index, index + 2))) {
      unpaired.add(0)
      return ranges
    }
    if (line[index] !== '`') {
      index += line[index] === '\\' ? 2 : 1
      continue
    }

    let start = index
    while (line[start] === '`') start += 1
    const length = start - index
    const closing = new RegExp(`(?<!\`)\`{${length}}(?!\`)`, 'g')
    closing.lastIndex = start
    const end = closing.exec(line)?.index
    if (end === undefined) {
      unpaired.add(length)
      index = start
      continue
    }

    // An unescaped pipe may separate two table cells, which ends the span
    if (!isAmbiguous && !/(?<!\\)\|/.test(line.slice(start, end))) {
      ranges.push({ start, end })
    }
    index = end + length
  }
  return ranges
}

// Scans lines in source order. The options cover two unclear cases. A fence indented less than the
// list item that holds the open block closes the block or, as in CommonMark, ends the item and opens
// a new block. "2." after paragraph text starts a list or, as in CommonMark, is text.
function findCodeRanges(
  text: string,
  options: { outdentedFenceCloses: boolean; anyNumberStartsList: boolean }
): TextRange[] {
  const ranges: TextRange[] = []
  const listOffsets: number[] = []
  const unpaired = new Set<number>()
  let fence: { marker: string; base: number; start: number } | null = null
  let isAfterText = false
  let isInHtml = false
  let nextLineStart = 0

  const endFence = (end: number) => {
    // An opening fence on the last line has no content
    if (fence?.marker.startsWith('`') && fence.start < end) {
      ranges.push({ start: fence.start, end, isBlock: true })
    }
    fence = null
  }

  for (const line of text.split('\n')) {
    const lineStart = nextLineStart
    nextLineStart += line.length + 1

    const expanded = expandTabs(line).replace(/ *\r?$/, '')
    let content = expanded.replace(/^ +/, '')
    let column = expanded.length - content.length

    if (fence) {
      const isClosing =
        CLOSING_FENCE_RE.test(content) &&
        content.startsWith(fence.marker) &&
        column - fence.base < 4 &&
        (options.outdentedFenceCloses || column >= fence.base)
      if (isClosing) {
        endFence(lineStart)
        continue
      }
      if (!content || column >= fence.base) continue
      // The list item that holds the block ends here
      endFence(lineStart)
    }

    if (!content) {
      unpaired.clear()
      isAfterText = false
      isInHtml = false
      continue
    }

    const openItems = listOffsets.length
    // A less indented line that only continues a paragraph leaves its list item open
    if (!isAfterText || startsBlock(content)) {
      while (listOffsets.length > 0 && column < listOffsets[listOffsets.length - 1]) {
        listOffsets.pop()
      }
    }
    let base = listOffsets[listOffsets.length - 1] ?? 0
    const isText =
      !options.anyNumberStartsList &&
      isAfterText &&
      listOffsets.length === openItems &&
      /^(?!1[.)] )\d+[.)]/.test(content)
    while (!isText && column - base < 4 && !THEMATIC_BREAK_RE.test(content)) {
      const [item, marker, gap] = content.match(LIST_MARKER_RE) ?? []
      if (item === undefined) break
      base = column + marker.length + (gap.length > 4 ? 1 : Math.max(gap.length, 1))
      listOffsets.push(base)
      column += item.length
      content = content.slice(item.length)
    }

    const opening = column - base < 4 ? content.match(OPENING_FENCE_RE) : null
    if (HTML_RE.test(content)) isInHtml = true
    // Fences in an HTML block are not fences, and from there on open and close cannot be told apart
    if (LONG_HTML_RE.test(content) || (isInHtml && opening)) return ranges
    if (opening) {
      fence = { marker: opening[1] ?? opening[2], base, start: nextLineStart }
      unpaired.clear()
      isAfterText = false
      continue
    }
    isAfterText = content !== '' && !HEADING_RE.test(content) && !THEMATIC_BREAK_RE.test(content)

    for (const { start, end } of findInlineCode(line, unpaired)) {
      ranges.push({ start: lineStart + start, end: lineStart + end })
    }
  }

  endFence(text.length)
  return ranges
}

// Blanks out code, so that image syntax can neither match in it nor run across it
function maskCode(text: string, ranges: TextRange[]): string {
  let masked = ''
  let end = 0
  for (const range of ranges) {
    const filler = range.isBlock ? '\n' : 'x'
    masked += text.slice(end, range.start) + filler.repeat(range.end - range.start)
    end = range.end
  }
  return masked + text.slice(end)
}

function removeInvalidImages(text: string, masked: string = text): string {
  let result = ''
  let end = 0
  // Images with a Feishu key stay, unless an invalid image surrounds them
  const candidates = masked.replace(IMAGE_RE, (image, target: string) =>
    target.startsWith('img_') ? 'x'.repeat(image.length) : image
  )
  for (const match of candidates.matchAll(IMAGE_RE)) {
    result += text.slice(end, match.index)
    end = match.index + match[0].length
  }
  return result + text.slice(end)
}

function removeInvalidImagesOutsideCode(text: string): string {
  // Only text that is code in every reading is treated as code
  const readings = [true, false].flatMap((outdentedFenceCloses) =>
    [true, false].map((anyNumberStartsList) =>
      maskCode(text, findCodeRanges(text, { outdentedFenceCloses, anyNumberStartsList }))
    )
  )
  const masked = Array.from({ length: text.length }, (_, index) =>
    readings.some((reading) => reading[index] === text[index]) ? text[index] : readings[0][index]
  ).join('')
  return removeInvalidImages(text, masked)
}

function stripInvalidImageKeys(text: string): string {
  if (!text.includes('![')) return text
  const result = removeInvalidImagesOutsideCode(text)
  // Check the message as it is sent. Text over the limit is split without regard to code blocks, and
  // trimming it or removing malformed image syntax can move a delimiter. A kept image could then end
  // up outside code, so keep none.
  const message = result.trim()
  const isSafe =
    message.length <= FEISHU_OUTBOUND_TEXT_LIMIT &&
    [result, message].every((sent) => removeInvalidImagesOutsideCode(sent) === sent)
  if (isSafe) return result

  // Removing an image inside another one completes the outer one, so repeat until nothing is left
  let stripped = text
  for (let previous = ''; stripped !== previous; ) {
    previous = stripped
    stripped = removeInvalidImages(stripped)
  }
  return stripped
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

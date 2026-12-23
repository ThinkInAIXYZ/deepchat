const IMAGE_RE = /!\[([^\]]*)\]\(([^)\s]+)\)/g

const LIST_MARKER_RE = /^([-+*]|\d{1,9}[.)])( +(?=\S)|$)/
const THEMATIC_BREAK_RE = /^([-*_])(?: *\1){2,}$/
const OPENING_FENCE_RE = /^(?:(`{3,})[^`]*|(~{3,}).*)$/
const CLOSING_FENCE_RE = /^(?:`{3,}|~{3,})$/
const HEADING_RE = /^#{1,6}(?: |$)/
const HTML_RE = /^<[a-z/!?]/i
// HTML blocks that a blank line does not end
const LONG_HTML_RE = /^<(?:[!?]|(?:pre|script|style|textarea)(?![\w-]))/i

type TextRange = { start: number; end: number }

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

// Scans lines in source order. Two cases are read as in CommonMark or, if `isLoose`, the other way:
// a fence indented less than the list item that holds the open block ends the item and opens a new
// block (loose: closes the block), and "2." after paragraph text is text (loose: a list item).
function findCodeRanges(text: string, isLoose: boolean): TextRange[] {
  const ranges: TextRange[] = []
  const listOffsets: number[] = []
  const unpaired = new Set<number>()
  let fence: { marker: string; base: number; start: number } | null = null
  let isAfterText = false
  let isInHtml = false
  let nextLineStart = 0

  const endFence = (end: number) => {
    if (fence?.marker.startsWith('`')) ranges.push({ start: fence.start, end })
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
        (isLoose || column >= fence.base)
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
      !isLoose &&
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

function removeInvalidImages(text: string, codeRangeSets: TextRange[][]): string {
  return text.replace(IMAGE_RE, (fullMatch, _alt: string, value: string, offset: number) => {
    if (value.startsWith('img_')) return fullMatch
    const end = offset + fullMatch.length
    const isCode = codeRangeSets.every((ranges) =>
      ranges.some((range) => offset >= range.start && end <= range.end)
    )
    return isCode ? fullMatch : ''
  })
}

function removeInvalidImagesOutsideCode(text: string): string {
  return removeInvalidImages(text, [findCodeRanges(text, true), findCodeRanges(text, false)])
}

function stripInvalidImageKeys(text: string): string {
  if (!text.includes('![')) return text
  const result = removeInvalidImagesOutsideCode(text)
  // Malformed image syntax can take a code delimiter with it. If that moved a kept image out of
  // code, keep none.
  const isStable = removeInvalidImagesOutsideCode(result) === result
  return isStable ? result : removeInvalidImages(text, [[]])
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

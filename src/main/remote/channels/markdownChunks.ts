export type CodeFence = { indent: string; marker: string; info: string }
type OpenFence = CodeFence & { start: number; bodyStart: number }

export const parseCodeFence = (line: string): CodeFence | null => {
  const [, indent = '', marker = '', info = ''] = line.match(/^([ \t]*)(`{3,}|~{3,})(.*)$/) ?? []
  return marker && !(marker.startsWith('`') && info.includes('`')) ? { indent, marker, info } : null
}

// Width of leading whitespace in columns, with a tab stop every four columns.
export const getIndentWidth = (indent: string): number =>
  Array.from(indent).reduce((width, char) => width + (char === '\t' ? 4 - (width % 4) : 1), 0)

// Indented four or more columns past the opening fence, a fence is code, not the end of the block.
export const isClosingFence = (line: string, open: CodeFence): boolean => {
  const fence = parseCodeFence(line)
  return (
    fence !== null &&
    fence.marker.startsWith(open.marker) &&
    !fence.info.trim() &&
    getIndentWidth(fence.indent) - getIndentWidth(open.indent) < 4
  )
}

// `~~~` is left out: Discord and Telegram show such a block as plain text.
const parseBacktickFence = (line: string): CodeFence | null => {
  const fence = parseCodeFence(line)
  return fence?.marker.startsWith('`') ? fence : null
}

const findOpenFence = (text: string): OpenFence | null => {
  let open: OpenFence | null = null
  let start = 0
  for (const line of text.split('\n')) {
    const bodyStart = start + line.length + 1
    if (open) {
      if (isClosingFence(line, open)) open = null
    } else {
      const fence = parseBacktickFence(line)
      if (fence) open = { ...fence, start, bodyStart }
    }
    start = bodyStart
  }
  return open
}

const findSplitIndex = (text: string, limit: number, splitAtSpaces: boolean): number => {
  const window = text.slice(0, limit)
  const index = Math.max(window.lastIndexOf('\n'), splitAtSpaces ? window.lastIndexOf(' ') : -1)
  if (index > Math.floor(limit * 0.55)) return index
  // An emoji can take two code units. A message that ends between them shows neither half.
  return /[\uD800-\uDBFF]$/.test(window) && limit > 1 ? limit - 1 : limit
}

// Keeps the indentation of an opening fence, because it decides which line closes the block.
const trimMessageStart = (text: string): string => {
  const [line] = text.replace(/^\s*\n/, '').split('\n', 1)
  const trimmed = text.trimStart()
  return parseBacktickFence(line) ? line + trimmed.slice(line.trimStart().length) : trimmed
}

const splitOnce = (text: string, limit: number, splitAtSpaces: boolean): [string, string] => {
  // A longer opening line is not a language name, and repeating it would fill the messages.
  const findFence = (end: number): OpenFence | null => {
    const fence = findOpenFence(text.slice(0, end))
    return fence && fence.bodyStart - fence.start <= limit / 4 ? fence : null
  }

  let room = limit
  let end = findSplitIndex(text, room, splitAtSpaces)
  let fence = findFence(end)
  let closing = ''
  while (fence) {
    closing = `\n${fence.indent}${fence.marker}`
    if (closing.length <= limit - room) break
    room = limit - closing.length
    end = findSplitIndex(text, room, false)
    fence = findFence(end)
  }

  if (!fence) return [text.slice(0, end).trimEnd(), trimMessageStart(text.slice(end))]
  if (fence.start > 0 && !text.slice(fence.bodyStart, end).trim()) {
    return [text.slice(0, fence.start).trimEnd(), text.slice(fence.start)]
  }

  const chunk = text.slice(0, end) + closing
  const tail = text.slice(end)
  const blankLines = tail.match(/^(?:[ \t]*\n)+/)?.[0]
  if (blankLines) {
    const [line] = tail.slice(blankLines.length).split('\n', 1)
    if (isClosingFence(line, fence)) {
      return [chunk, trimMessageStart(tail.slice(blankLines.length + line.length))]
    }
  }
  return [chunk, text.slice(fence.start, fence.bodyStart) + tail.replace(/^\n/, '')]
}

// For messages that are not rendered as Markdown: cuts at line breaks and adds nothing.
export const chunkPlainText = (text: string, limit: number): string[] => {
  const chunks: string[] = []
  let remaining = text.trim()
  while (remaining.length > limit) {
    const end = findSplitIndex(remaining, limit, false)
    chunks.push(remaining.slice(0, end).trim())
    remaining = remaining.slice(end).trim()
  }
  if (remaining) chunks.push(remaining)
  return chunks
}

// Splits a reply into messages. A code block that does not fit is closed at the end of a message
// and opened again in the next one, because each message is rendered on its own.
export const chunkMarkdownText = (
  text: string,
  limit: number,
  options: { splitAtSpaces?: boolean } = {}
): string[] => {
  const chunks: string[] = []
  let remaining = text.trim()
  while (remaining.length > limit) {
    const [chunk, rest] = splitOnce(remaining, limit, options.splitAtSpaces ?? false)
    if (chunk) chunks.push(chunk)
    remaining = rest
  }
  if (remaining) chunks.push(remaining)
  return chunks
}

// While a reply is streamed, its closing fence can arrive one backtick at a time. If only such a
// part goes to a new message, that message is no longer needed once the fence is complete, so it
// waits for the next update or the end of the reply. Messages that were already sent stay.
export const deferPartialClosingFence = (chunks: string[], sentCount: number): string[] => {
  if (chunks.length < 2 || chunks.length <= sentCount) return chunks
  const [opening, ...body] = chunks[chunks.length - 1].split('\n')
  const fence = parseBacktickFence(opening)
  const isPartialClosing =
    fence !== null &&
    fence.marker.startsWith(body.join('\n').trim()) &&
    chunks[chunks.length - 2].endsWith(`\n${fence.indent}${fence.marker}`)
  return isPartialClosing ? chunks.slice(0, -1) : chunks
}

const PLACEHOLDER_PREFIX = '⁣CB⁣'
const INLINE_PLACEHOLDER_PREFIX = '⁣CI⁣'
const LINK_URL_PLACEHOLDER_PREFIX = '⁣LU⁣'
const PLACEHOLDER_SUFFIX = '⁣'

const HTML_ESCAPE_MAP: Record<string, string> = {
  '&': '&amp;',
  '<': '&lt;',
  '>': '&gt;'
}

const escapeHtml = (value: string): string =>
  value.replace(/[&<>]/g, (char) => HTML_ESCAPE_MAP[char] ?? char)

const sanitizeLanguage = (value: string): string => value.replace(/[^a-zA-Z0-9_+\-.]/g, '')

const renderCodeBlock = (lang: string, body: string): string => {
  const escapedBody = escapeHtml(body.replace(/\n+$/g, ''))
  const language = sanitizeLanguage(lang)
  if (language) {
    return `<pre><code class="language-${language}">${escapedBody}</code></pre>`
  }
  return `<pre>${escapedBody}</pre>`
}

const renderInlineCode = (body: string): string => `<code>${escapeHtml(body)}</code>`

const parseMarkdownTableRow = (line: string): string[] | null => {
  const trimmed = line.trim()
  if (!trimmed.includes('|')) {
    return null
  }

  const withoutOuterPipes =
    trimmed.startsWith('|') && trimmed.endsWith('|') ? trimmed.slice(1, -1) : trimmed
  const cells = withoutOuterPipes.split('|').map((cell) => cell.trim())

  return cells.length >= 2 ? cells : null
}

const isMarkdownTableSeparator = (cells: string[]): boolean =>
  cells.length >= 2 &&
  cells.every((cell) => {
    const normalized = cell.replace(/\s/g, '')
    return /^:?-{3,}:?$/.test(normalized)
  })

const getCellWidth = (cell: string): number => Array.from(cell).length

const padCell = (cell: string, width: number): string =>
  `${cell}${' '.repeat(Math.max(0, width - getCellWidth(cell)))}`

const formatMarkdownTableAsText = (rows: string[][]): string => {
  const columnCount = rows.reduce((max, row) => Math.max(max, row.length), 0)
  const normalizedRows = rows.map((row) =>
    Array.from({ length: columnCount }, (_, index) => row[index] ?? '')
  )
  const widths = Array.from({ length: columnCount }, (_, index) =>
    Math.max(2, ...normalizedRows.map((row) => getCellWidth(row[index] ?? '')))
  )

  const formatRow = (row: string[]): string =>
    row
      .map((cell, index) => padCell(cell, widths[index] ?? 2))
      .join(' | ')
      .trimEnd()
  const separator = widths.map((width) => '-'.repeat(width)).join('-|-')

  return [formatRow(normalizedRows[0] ?? []), separator, ...normalizedRows.slice(1).map(formatRow)]
    .filter(Boolean)
    .join('\n')
}

type CodeFence = { indent: string; marker: string; info: string }

const parseCodeFence = (line: string): CodeFence | null => {
  const [, indent = '', marker = '', info = ''] = line.match(/^([ \t]*)(`{3,}|~{3,})(.*)$/) ?? []
  return marker && !(marker.startsWith('`') && info.includes('`')) ? { indent, marker, info } : null
}

// Width of leading whitespace in columns, with a tab stop every four columns.
const getIndentWidth = (indent: string): number =>
  Array.from(indent).reduce((width, char) => width + (char === '\t' ? 4 - (width % 4) : 1), 0)

// Indented four or more columns past the opening fence, a fence is code, not the end of the block.
const isClosingFence = (line: string, open: CodeFence): boolean => {
  const fence = parseCodeFence(line)
  return (
    fence !== null &&
    fence.marker.startsWith(open.marker) &&
    !fence.info.trim() &&
    getIndentWidth(fence.indent) - getIndentWidth(open.indent) < 4
  )
}

const convertMarkdownTablesToCodeBlocks = (text: string): string => {
  const lines = text.split('\n')
  const output: string[] = []
  let index = 0
  let openFence: CodeFence | null = null

  while (index < lines.length) {
    const line = lines[index] ?? ''
    if (openFence) {
      if (isClosingFence(line, openFence)) openFence = null
      output.push(line)
      index += 1
      continue
    }

    openFence = parseCodeFence(line)
    if (openFence) {
      output.push(line)
      index += 1
      continue
    }

    const header = parseMarkdownTableRow(line)
    const separator = parseMarkdownTableRow(lines[index + 1] ?? '')

    if (header && separator && isMarkdownTableSeparator(separator)) {
      const rows: string[][] = [header]
      index += 2

      while (index < lines.length) {
        const row = parseMarkdownTableRow(lines[index] ?? '')
        if (!row || isMarkdownTableSeparator(row)) {
          break
        }
        rows.push(row)
        index += 1
      }

      output.push('```')
      output.push(formatMarkdownTableAsText(rows))
      output.push('```')
      continue
    }

    output.push(line)
    index += 1
  }

  return output.join('\n')
}

// A fence nested in a list item is indented; that indentation is not part of the code.
const removeFenceIndent = (line: string, fenceWidth: number): string => {
  const indent = line.match(/^[ \t]*/)?.[0] ?? ''
  if (fenceWidth % 4 !== 0 && indent.includes('\t')) {
    // The line does not move by whole tab stops, so its tabs would change their width.
    const width = getIndentWidth(indent) - fenceWidth
    return ' '.repeat(Math.max(0, width)) + line.slice(indent.length)
  }

  let end = 0
  for (let width = 0; width < fenceWidth && end < indent.length; end += 1) {
    width += indent[end] === '\t' ? 4 - (width % 4) : 1
  }
  return line.slice(end)
}

// Reads fences in source order, so a fence inside an open block is always part of its code.
const extractFencedCodeBlocks = (
  text: string,
  store: Array<{ lang: string; body: string }>
): string => {
  const lines = text.split('\n')
  const output: string[] = []
  let index = 0

  while (index < lines.length) {
    const line = lines[index] ?? ''
    const open = parseCodeFence(line)
    index += 1
    if (!open || !open.marker.startsWith('`')) {
      output.push(line)
      continue
    }

    // Without a closing fence the reply is still streaming and the block runs to the end.
    const fenceWidth = getIndentWidth(open.indent)
    const body: string[] = []
    while (index < lines.length && !isClosingFence(lines[index] ?? '', open)) {
      body.push(removeFenceIndent(lines[index] ?? '', fenceWidth))
      index += 1
    }
    index += 1

    const blockIndex = store.push({ lang: open.info.trim(), body: body.join('\n') }) - 1
    output.push(`${PLACEHOLDER_PREFIX}${blockIndex}${PLACEHOLDER_SUFFIX}`)
  }

  // Empty blocks and nothing else would be an empty message, which Telegram rejects.
  const hasText = output.some((line) => line.trim() && !line.startsWith(PLACEHOLDER_PREFIX))
  if (!hasText && store.every((block) => !block.body.trim())) {
    store.length = 0
    return text
  }

  return output.join('\n')
}

const extractInlineCode = (text: string, store: string[]): string =>
  text.replace(/`([^`\n]+)`/g, (_match, body: string) => {
    const index = store.push(body) - 1
    return `${INLINE_PLACEHOLDER_PREFIX}${index}${PLACEHOLDER_SUFFIX}`
  })

const renderLine = (line: string): { content: string; isBlockquote: boolean } => {
  let working = line
  let isBlockquote = false

  const bqMatch = working.match(/^(\s*)>\s?(.*)$/)
  if (bqMatch) {
    isBlockquote = true
    working = bqMatch[2]
  }

  if (/^\s*(?:---+|\*\*\*+|___+)\s*$/.test(working)) {
    return { content: escapeHtml('———'), isBlockquote }
  }

  const headingMatch = working.match(/^(\s*)#{1,6}\s+(.+?)\s*#*\s*$/)
  if (headingMatch) {
    working = `${headingMatch[1]}**${headingMatch[2]}**`
  }

  working = working.replace(/^(\s*)[-*+]\s+/, '$1• ')

  let escaped = escapeHtml(working)

  // Keep URLs out of the line while the emphasis rules below run over it.
  const linkUrls: string[] = []
  escaped = escaped.replace(
    /\[([^\]\n]+)\]\(((?:\([^()\s]*\)|[^)\s])+?)\)/g,
    (_match, label: string, url: string) => {
      const index = linkUrls.push(url.replace(/"/g, '&quot;')) - 1
      return `<a href="${LINK_URL_PLACEHOLDER_PREFIX}${index}${PLACEHOLDER_SUFFIX}">${label}</a>`
    }
  )

  escaped = escaped.replace(/\*\*([^\s*][^*\n]*?[^\s*]|[^\s*])\*\*/g, '<b>$1</b>')
  escaped = escaped.replace(/__([^\s_][^_\n]*?[^\s_]|[^\s_])__/g, '<b>$1</b>')

  escaped = escaped.replace(
    /(^|[\s([{"'>])\*([^\s*][^*\n]*?[^\s*]|[^\s*])\*(?=[\s).,;:!?\]}"'<]|$)/g,
    '$1<i>$2</i>'
  )

  escaped = escaped.replace(
    /(^|[\s([{"'>])_([^\s_][^_\n]*?[^\s_]|[^\s_])_(?=[\s).,;:!?\]}"'<]|$)/g,
    '$1<i>$2</i>'
  )

  escaped = escaped.replace(/~~([^~\n]+)~~/g, '<s>$1</s>')

  // Only the hrefs written above can contain a raw `<`; literal text was escaped.
  const linkHrefPattern = new RegExp(
    `<a href="${LINK_URL_PLACEHOLDER_PREFIX}(\\d+)${PLACEHOLDER_SUFFIX}">`,
    'g'
  )
  escaped = escaped.replace(
    linkHrefPattern,
    (_match, indexValue: string) => `<a href="${linkUrls[Number(indexValue)]}">`
  )

  return { content: escaped, isBlockquote }
}

const restoreCodeBlocks = (
  text: string,
  blocks: Array<{ lang: string; body: string }>,
  inlines: string[]
): string => {
  const blockPattern = new RegExp(`${PLACEHOLDER_PREFIX}(\\d+)${PLACEHOLDER_SUFFIX}`, 'g')
  const inlinePattern = new RegExp(`${INLINE_PLACEHOLDER_PREFIX}(\\d+)${PLACEHOLDER_SUFFIX}`, 'g')

  let result = text.replace(blockPattern, (_, indexValue: string) => {
    const block = blocks[Number(indexValue)]
    if (!block) {
      return ''
    }
    return renderCodeBlock(block.lang, block.body)
  })

  result = result.replace(inlinePattern, (_, indexValue: string) => {
    const body = inlines[Number(indexValue)]
    if (body === undefined) {
      return ''
    }
    return renderInlineCode(body)
  })

  return result
}

const collapseExcessNewlines = (text: string): string => text.replace(/\n{3,}/g, '\n\n')

export const convertMarkdownToTelegramHtml = (input: string): string => {
  if (!input) {
    return ''
  }

  try {
    const normalized = convertMarkdownTablesToCodeBlocks(
      input.replace(/\r\n/g, '\n').replace(/\r/g, '\n')
    )

    const codeBlocks: Array<{ lang: string; body: string }> = []
    const codeInlines: string[] = []

    const withoutFenced = extractFencedCodeBlocks(normalized, codeBlocks)
    const withoutInline = extractInlineCode(withoutFenced, codeInlines)

    const lines = withoutInline.split('\n')
    const out: string[] = []
    let openBlockquote = false

    for (const rawLine of lines) {
      const { content, isBlockquote } = renderLine(rawLine)

      if (isBlockquote && !openBlockquote) {
        out.push('<blockquote>')
        openBlockquote = true
      } else if (!isBlockquote && openBlockquote) {
        out.push('</blockquote>')
        openBlockquote = false
      }

      out.push(content)
    }

    if (openBlockquote) {
      out.push('</blockquote>')
    }

    const joined = collapseExcessNewlines(out.join('\n'))
    return restoreCodeBlocks(joined, codeBlocks, codeInlines)
  } catch {
    return escapeHtml(input)
  }
}

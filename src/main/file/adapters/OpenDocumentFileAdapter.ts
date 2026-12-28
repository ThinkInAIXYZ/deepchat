import { BaseFileAdapter } from './BaseFileAdapter'
import fs from 'fs/promises'
import path from 'path'
import { unzip } from 'fflate'
import { parseStringPromise } from 'xml2js'
import { getMarkdownCodeFence } from './markdownFence'
import { tableCellText } from './tableCell'

type XmlNode = {
  '#name': string
  _?: string
  $?: Record<string, string>
  $$?: XmlNode[]
}

type TableRow = { cells: Array<{ text: string; count: number }>; count: number }

const PARAGRAPHS = new Set(['text:p', 'text:h'])
// Comments and image descriptions sit inside a paragraph but are not part of its sentence
const ANCHORED_BLOCKS = new Set(['office:annotation', 'svg:title', 'svg:desc'])
// Nothing yet, or only line breaks and whitespace before them
const LEADING_BREAKS = /^(?:\s*\n)?$/
// The count comes from the file, so a broken one must not create a huge string
const MAX_SPACE_RUN = 1000
const TABLE_CELLS = new Set(['table:table-cell', 'table:covered-table-cell'])
const TABLE_ROW_GROUPS = new Set([
  'table:table-header-rows',
  'table:table-rows',
  'table:table-row-group'
])
// Equal cells and rows are stored once with a count, which can be broken as well. This many
// characters can be added for them in a document
const MAX_REPEATED_TEXT = 1_000_000

// XML collapses repeated spaces, so OpenDocument stores a run of them as <text:s text:c="4"/>
const spaceRun = (node: XmlNode): string => {
  const count = node.$?.['text:c'] ?? '1'
  return ' '.repeat(/^\d+$/.test(count) ? Math.min(Number(count), MAX_SPACE_RUN) : 1)
}

const repeatCount = (node: XmlNode, attribute: string): number => {
  const count = node.$?.[attribute] ?? '1'
  return /^\d+$/.test(count) ? Math.max(Number(count), 1) : 1
}

const containsTable = (node: XmlNode): boolean =>
  (node.$$ ?? []).some((child) => child['#name'] === 'table:table' || containsTable(child))

export class OpenDocumentFileAdapter extends BaseFileAdapter {
  private fileContent: string | undefined
  private maxFileSize: number
  private textDecoder = new TextDecoder()
  private repeatedText = 0

  constructor(filePath: string, maxFileSize: number) {
    super(filePath)
    this.maxFileSize = maxFileSize
  }

  protected getFileDescription(): string | undefined {
    const ext = path.extname(this.filePath).toLowerCase()
    if (ext === '.odp') {
      return 'OpenDocument Presentation'
    }
    return 'OpenDocument Text'
  }

  private async extractContentXml(): Promise<string | undefined> {
    const stats = await fs.stat(this.filePath)
    if (stats.size > this.maxFileSize) {
      return undefined
    }

    const fileBuffer = await fs.readFile(this.filePath)
    const zipBuffer = new Uint8Array(
      fileBuffer.buffer,
      fileBuffer.byteOffset,
      fileBuffer.byteLength
    )

    return new Promise((resolve, reject) => {
      unzip(zipBuffer, (error, result) => {
        if (error) {
          reject(error)
          return
        }

        const content = result['content.xml']
        resolve(content ? this.textDecoder.decode(content) : undefined)
      })
    })
  }

  // Collects one line per paragraph, heading or table row, in document order
  private collectLines(node: XmlNode, lines: string[] = []): string[] {
    // A table around another one is page layout: keep its paragraphs
    if (node['#name'] === 'table:table' && !containsTable(node)) {
      const otherLines: string[] = []
      const tableLines = this.tableLines(this.tableRows(node, otherLines))
      if (tableLines) {
        for (const line of otherLines.concat(tableLines)) lines.push(line)
        return lines
      }
    }
    if (node['#name'] === '__text__') {
      const value = node._?.trim()
      if (value) {
        lines.push(value)
      }
    } else if (PARAGRAPHS.has(node['#name'])) {
      // Reserve the line first so that blocks anchored in the paragraph come after it
      const index = lines.push('') - 1
      lines[index] = this.paragraphText(node, lines)
        .trimEnd()
        .replace(/^\s*\n/, '')
    } else {
      node.$$?.forEach((child) => this.collectLines(child, lines))
    }
    return lines
  }

  // Rows can be grouped, for example as the header. Text outside of them, like the title of the
  // table, goes to `otherLines`
  private tableRows(node: XmlNode, otherLines: string[], rows: TableRow[] = []): TableRow[] {
    for (const child of node.$$ ?? []) {
      if (child['#name'] === 'table:table-row') {
        rows.push(this.tableRow(child))
      } else if (TABLE_ROW_GROUPS.has(child['#name'])) {
        this.tableRows(child, otherLines, rows)
      } else {
        this.collectLines(child, otherLines)
      }
    }
    return rows
  }

  // Cells covered by a merged one are empty
  private tableRow(node: XmlNode): TableRow {
    const cells = (node.$$ ?? [])
      .filter((child) => TABLE_CELLS.has(child['#name']))
      .map((cell) => ({
        text: tableCellText(this.collectLines(cell)),
        count: repeatCount(cell, 'table:number-columns-repeated')
      }))
    // Nothing comes after the empty cells at the end that they would have to keep in place
    const last = cells.at(-1)
    if (last && !last.text) last.count = 1
    return { cells, count: repeatCount(node, 'table:number-rows-repeated') }
  }

  // Returns undefined for a table that is read as paragraphs. One with a single column is a text
  // box, and one with too much repeated text is probably broken
  private tableLines(rows: TableRow[]): string[] | undefined {
    if (!rows.some(({ cells }) => cells.length > 1 || cells[0]?.count > 1)) return undefined

    const rowsWithText = rows.filter(({ cells }) => cells.some(({ text }) => text))
    let added = 0
    for (const { cells, count } of rowsWithText) {
      const stored = cells.reduce((sum, { text }) => sum + text.length + 1, 0)
      const expanded = cells.reduce((sum, cell) => sum + (cell.text.length + 1) * cell.count, 0)
      added += expanded * count - stored
    }
    if (this.repeatedText + added > MAX_REPEATED_TEXT) return undefined
    this.repeatedText += added

    return rowsWithText.flatMap(({ cells, count }) => {
      const line = cells.flatMap((cell) => Array<string>(cell.count).fill(cell.text)).join('\t')
      return Array<string>(count).fill(line)
    })
  }

  // `text` is what the paragraph holds so far. Only layout whitespace of the XML is dropped at its
  // start, also after leading line breaks, which are dropped later: spaces and tabs written as
  // elements are indentation.
  private paragraphText(node: XmlNode, lines: string[], text = ''): string {
    for (const child of node.$$ ?? []) {
      const name = child['#name']
      if (name === '__text__') {
        const value = child._?.replace(/\s+/g, ' ') ?? ''
        text += LEADING_BREAKS.test(text) ? value.trimStart() : value
      } else if (name === 'text:s') {
        text += spaceRun(child)
      } else if (name === 'text:tab') {
        text += '\t'
      } else if (name === 'text:line-break') {
        text += '\n'
      } else if (PARAGRAPHS.has(name) || ANCHORED_BLOCKS.has(name) || name === 'table:table') {
        this.collectLines(child, lines)
      } else {
        text = this.paragraphText(child, lines, text)
      }
    }
    return text
  }

  async getContent(): Promise<string | undefined> {
    if (this.fileContent === undefined) {
      try {
        const contentXml = await this.extractContentXml()
        if (!contentXml) {
          return undefined
        }

        // The default result groups children by tag name, which loses the document order
        const root = await parseStringPromise(contentXml, {
          explicitRoot: false,
          explicitChildren: true,
          preserveChildrenOrder: true,
          charsAsChildren: true,
          includeWhiteChars: true
        })
        this.fileContent = this.collectLines(root?.['office:body']?.[0] ?? root)
          .filter((line) => line.length > 0)
          .join('\n')
          .replace(/\n{3,}/g, '\n\n')
      } catch (error) {
        console.error('Error extracting text from OpenDocument file:', error)
        this.fileContent = `Error processing OpenDocument file: ${(error as Error).message}`
      }
    }

    return this.fileContent
  }

  public async getLLMContent(): Promise<string | undefined> {
    const content = await this.getContent()
    if (!content) {
      return undefined
    }
    const fence = getMarkdownCodeFence(content)

    return `
    # OpenDocument File Description

    ## Document Content
${fence}
${content}
${fence}
`
  }

  async getThumbnail(): Promise<string | undefined> {
    return ''
  }
}

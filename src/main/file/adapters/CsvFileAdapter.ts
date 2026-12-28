import { BaseFileAdapter } from './BaseFileAdapter'
import fs from 'fs/promises'
import path from 'path'
import { readTextFile } from '../readTextFile'

const HEADER_SCAN_LENGTH = 64 * 1024

export class CsvFileAdapter extends BaseFileAdapter {
  private fileContent: string | undefined
  private maxFileSize: number

  constructor(filePath: string, maxFileSize: number) {
    super(filePath)
    this.maxFileSize = maxFileSize
    this.fileContent = undefined
  }

  protected getFileDescription(): string | undefined {
    return 'CSV File'
  }

  // Excel writes .csv files with semicolons where the comma is the decimal separator. The header
  // row, the first with any text, tells which one a file uses. Quoted names may contain either,
  // so only separators outside quotes count. Rows before the header hold nothing but separators:
  // the parser starts at the header too, or it would read `,,` as a name in a semicolon file.
  private findHeader(content: string): { delimiter: string; start: number } {
    if (path.extname(this.filePath).toLowerCase() === '.tsv') return { delimiter: '\t', start: 0 }
    const end = Math.min(content.length, HEADER_SCAN_LENGTH)
    let commas = 0
    let semicolons = 0
    let rowStart = 0
    let rowHasText = false
    // As in the parser, a quote opens a quoted cell only before any other text in it
    let blank = true
    for (let i = 0; i < end; i++) {
      const char = content[i]
      if (char === '\n' || char === '\r') {
        if (rowHasText) break
        commas = 0
        semicolons = 0
        rowStart = i + 1
        blank = true
      } else if (char === ',' || char === ';') {
        if (char === ',') commas++
        else semicolons++
        blank = true
      } else if (/\S/.test(char)) {
        const quoted =
          char === '"' && blank
            ? (this.readQuotedCell(content, i + 1, ';') ?? this.readQuotedCell(content, i + 1, ','))
            : undefined
        if (quoted) i = quoted.next - 1
        rowHasText ||= quoted?.value !== ''
        blank = false
      }
    }
    return { delimiter: semicolons > commas ? ';' : ',', start: rowHasText ? rowStart : 0 }
  }

  private parseDelimitedContent(content: string): string[][] {
    // A leading BOM would otherwise become part of the first header name
    const text = content.startsWith('\uFEFF') ? content.slice(1) : content
    const { delimiter, start } = this.findHeader(text)
    // Characters that end a run of plain cell text
    const special =
      delimiter === '\t' ? /[\t\r\n"]/g : delimiter === ';' ? /[;\r\n"]/g : /[,\r\n"]/g
    const rows: string[][] = []
    let row: string[] = []
    let cell = ''
    // Whether the current cell has only whitespace so far; a quote opens a quoted cell only then
    let blank = true
    // A quoted cell keeps its inner whitespace; only unquoted cells are trimmed
    let quotedCell = false

    const endCell = () => {
      // Line breaks inside a quoted cell would split the markdown table row
      const value = cell.replace(/\r?\n|\r/g, ' ')
      row.push(quotedCell ? value : value.trim())
      cell = ''
      blank = true
      quotedCell = false
    }
    const endRow = () => {
      endCell()
      if (row.some((value) => value.length > 0)) rows.push(row)
      row = []
    }

    let i = start
    while (i < text.length) {
      special.lastIndex = i
      const match = special.exec(text)
      const end = match ? match.index : text.length
      if (end > i) {
        const run = text.slice(i, end)
        // The only text allowed after a closing quote is spaces, which are not data
        if (!quotedCell) cell += run
        if (blank && /\S/.test(run)) blank = false
      }
      if (!match) break

      const char = match[0]
      i = end + 1
      if (char === delimiter) {
        endCell()
      } else if (char === '\n' || char === '\r') {
        if (char === '\r' && text[i] === '\n') i++
        endRow()
      } else if (!blank) {
        // A quote inside unquoted text is data
        cell += char
      } else {
        const quoted = this.readQuotedCell(text, i, delimiter)
        if (quoted) {
          cell = quoted.value
          quotedCell = true
          blank = false
          i = quoted.next
        } else {
          // The quote is never closed: keep it as data so the rows that follow
          // are still read as rows
          cell += char
          blank = false
        }
      }
    }
    if (cell !== '' || row.length > 0) endRow()
    return rows
  }

  // Reads a quoted cell whose opening quote is just before `start`. A closing quote must be
  // followed by the delimiter, a line break or the end of the text (spaces may come first).
  // Returns undefined when the quote has no such closing quote, which means the cell was not
  // really quoted.
  private readQuotedCell(
    text: string,
    start: number,
    delimiter: string
  ): { value: string; next: number } | undefined {
    const parts: string[] = []
    let i = start
    for (;;) {
      const close = text.indexOf('"', i)
      if (close === -1) return undefined
      parts.push(text.slice(i, close))
      if (text[close + 1] === '"') {
        parts.push('"')
        i = close + 2
        continue
      }
      let after = close + 1
      while (text[after] === ' ' || (text[after] === '\t' && delimiter !== '\t')) after++
      const next = text[after]
      if (next !== undefined && next !== delimiter && next !== '\n' && next !== '\r') {
        return undefined
      }
      return { value: parts.join(''), next: close + 1 }
    }
  }

  private generateTableMarkdown(rows: string[][]): string {
    if (rows.length === 0) return ''

    // A bare pipe inside a cell would start another column. Backslashes right before it are
    // doubled, or some parsers read them as the escape and split the cell after all
    const [headers, ...data] = rows.map((row) =>
      row.map((cell) => cell.replace(/(?<!\\)(\\*)\|/g, '$1$1\\|'))
    )

    let markdown = '| ' + headers.join(' | ') + ' |\n'
    markdown += '| ' + headers.map(() => '---').join(' | ') + ' |\n'

    data.forEach((row) => {
      markdown += '| ' + row.join(' | ') + ' |\n'
    })

    return markdown
  }

  public async getLLMContent(): Promise<string | undefined> {
    const content = await this.getContent()

    if (!content) return undefined

    const csvRows = this.parseDelimitedContent(content)
    const headers = csvRows[0] || []

    const fileDescription = `
      # CSV File Description

      ## Basic CSV File Information
      * **Total Rows:** ${csvRows.length}
      * **Total Columns:** ${headers.length}

      ## Column Headers
      ${headers.map((header, index) => `${index + 1}. ${header}`).join('\n')}

      ## Data Preview (First 10 Rows)
      ${this.generateTableMarkdown(csvRows.slice(0, 11))}
      `
    return fileDescription
  }

  async getContent(): Promise<string | undefined> {
    if (this.fileContent === undefined) {
      const fullPath = path.join(this.filePath)
      const stats = await fs.stat(fullPath)
      if (stats.size <= this.maxFileSize) {
        this.fileContent = await readTextFile(fullPath)
      }
    }
    return this.fileContent
  }

  async getThumbnail(): Promise<string | undefined> {
    return ''
  }
}

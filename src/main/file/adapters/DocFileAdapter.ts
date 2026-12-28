import { BaseFileAdapter } from './BaseFileAdapter'
import fs from 'fs/promises'
import { unzip } from 'fflate'
import TurndownService from 'turndown'
import { getMarkdownCodeFence } from './markdownFence'

// Word allows no more columns. The widths come from the file, so broken ones must not create a huge
// table
const MAX_TABLE_COLUMNS = 63

export class DocFileAdapter extends BaseFileAdapter {
  private fileContent: string | undefined
  private maxFileSize: number
  private htmlContent: string | undefined
  private documentError: string | undefined
  private hasShiftedRows = false
  private turndownService: TurndownService

  constructor(filePath: string, maxFileSize: number) {
    super(filePath)
    this.maxFileSize = maxFileSize
    this.turndownService = new TurndownService({
      headingStyle: 'atx',
      codeBlockStyle: 'fenced'
    })
    this.addTableRules()
  }

  // Turndown has no rule for tables and would write every cell as a paragraph of its own
  private addTableRules(): void {
    const cellText = new WeakMap<Node, string>()

    this.turndownService.addRule('tableCell', {
      filter: ['th', 'td'],
      replacement: (content, node) => {
        cellText.set(
          node,
          content
            .trim()
            .replace(/\s*\n\s*/g, '<br>')
            .replace(/\|/g, '\\|')
        )
        return `\n\n${content}\n\n`
      }
    })
    this.turndownService.addRule('table', {
      filter: 'table',
      replacement: (content, node) => {
        const rows = this.hasShiftedRows ? undefined : this.tableRows(node as HTMLElement, cellText)
        const width = rows?.reduce((max, row) => Math.max(max, row.length), 0) ?? 0
        // One column is a text box, and a table around another one is page layout
        if (!rows || width < 2 || (node as HTMLElement).querySelector('table')) {
          return `\n\n${content}\n\n`
        }
        const lines = rows.map(
          (row) =>
            `| ${Array.from({ length: width }, (_, index) => row[index] ?? '').join(' | ')} |`
        )
        lines.splice(1, 0, `|${' --- |'.repeat(width)}`)
        return `\n\n${lines.join('\n')}\n\n`
      }
    })
  }

  // The text of a merged cell is in its first column and row, the others it covers stay empty.
  // Returns undefined for a table that is too wide
  private tableRows(table: HTMLElement, cellText: WeakMap<Node, string>): string[][] | undefined {
    const rows: string[][] = []
    const coveredRows: number[] = []

    for (const tableRow of Array.from(table.querySelectorAll('tr'))) {
      const row: string[] = []
      const skipCovered = () => {
        while (coveredRows[row.length] > 0) {
          coveredRows[row.length]--
          row.push('')
        }
      }
      for (const cell of Array.from(tableRow.children)) {
        skipCovered()
        // A width that makes no sense must not drop the text of the cell
        const columns = Math.max(Number(cell.getAttribute('colspan')) || 1, 1)
        const rowSpan = Number(cell.getAttribute('rowspan')) || 1
        if (row.length + columns > MAX_TABLE_COLUMNS) return undefined
        for (let index = 0; index < columns; index++) {
          coveredRows[row.length] = rowSpan - 1
          row.push(index === 0 ? (cellText.get(cell) ?? '') : '')
        }
      }
      skipCovered()
      rows.push(row)
    }
    return rows
  }

  protected getFileDescription(): string | undefined {
    return 'Word Document'
  }

  private async loadDocumentContent(): Promise<string | undefined> {
    if (!this.htmlContent) {
      const stats = await fs.stat(this.filePath)
      if (stats.size <= this.maxFileSize) {
        const buffer = await fs.readFile(this.filePath)
        this.hasShiftedRows = await hasShiftedRows(buffer)
        type MammothApi = typeof import('mammoth')
        const mammothModule = (await import('mammoth')) as MammothApi & { default?: MammothApi }
        const mammoth = mammothModule.default ?? mammothModule
        try {
          const result = await mammoth.convertToHtml(
            {
              buffer
            },
            {
              convertImage: mammoth.images.imgElement(function (_image) {
                return Promise.resolve({ type: 'ignore', src: '' })
              })
            }
          )
          this.htmlContent = result.value
        } catch (error) {
          const rawText = await mammoth.extractRawText({ buffer }).catch(() => undefined)
          if (rawText?.value) {
            this.htmlContent = rawText.value
              .split(/\n{2,}/)
              .map((paragraph) => `<p>${escapeHtml(paragraph)}</p>`)
              .join('\n')
            return this.htmlContent
          }

          this.documentError = `Error processing Word document: ${(error as Error).message}`
          console.error('Error extracting text from Word document:', error)
        }
      }
    }
    return this.htmlContent
  }

  private paginateContent(markdown: string): string[] {
    const pages = markdown.split(/(?=^(?:# |## ))/m).filter((page) => page.trim() !== '')
    return pages.length > 0 ? pages : [markdown]
  }

  async getContent(): Promise<string | undefined> {
    if (this.fileContent === undefined) {
      const html = await this.loadDocumentContent()
      if (html) {
        const markdown = this.turndownService.turndown(html)
        this.fileContent = markdown
      } else if (this.documentError) {
        this.fileContent = this.documentError
      }
    }
    return this.fileContent
  }

  public async getLLMContent(): Promise<string | undefined> {
    const html = await this.loadDocumentContent()
    if (!html) return this.documentError

    const markdown = this.turndownService.turndown(html)
    const pages = this.paginateContent(markdown)

    const fileDescription = `
    # Word Document Description

    ## Basic Word Document Information
    * **Total Pages:** ${pages.length}

    ## Document Content \n
    `

    const pagesContent = pages
      .map((page, index) => {
        const fence = getMarkdownCodeFence(page)
        return `### Page ${index + 1}
${fence}
${page}
${fence}
`
      })
      .join('\n')

    return fileDescription + pagesContent
  }

  async getThumbnail(): Promise<string | undefined> {
    return ''
  }
}

// A row can start after the first column of its table, but mammoth leaves out how many columns it
// skips. The HTML doesn't show which values are in the wrong column, so such a document keeps its
// tables as paragraphs
async function hasShiftedRows(docx: Buffer): Promise<boolean> {
  return new Promise((resolve) => {
    unzip(docx, { filter: ({ name }) => name.endsWith('.xml') }, (error, files) =>
      // Leave it to mammoth to report a file that can't be read
      resolve(
        !error &&
          Object.values(files).some((data) =>
            Buffer.from(data.buffer, data.byteOffset, data.byteLength).includes('gridBefore')
          )
      )
    )
  })
}

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

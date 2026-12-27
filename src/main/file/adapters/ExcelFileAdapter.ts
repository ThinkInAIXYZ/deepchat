import { BaseFileAdapter } from './BaseFileAdapter'
import fs from 'fs/promises'
import type * as XLSX from 'xlsx'
import { getMarkdownCodeFence } from './markdownFence'

type XlsxModule = typeof import('xlsx')
let xlsxModulePromise: Promise<XlsxModule> | null = null

function loadXlsx(): Promise<XlsxModule> {
  xlsxModulePromise ??= import('xlsx')
    .then((module) => (module.default ? { ...module.default, ...module } : module))
    .catch((error: unknown) => {
      xlsxModulePromise = null
      throw error
    })
  return xlsxModulePromise
}

export class ExcelFileAdapter extends BaseFileAdapter {
  private fileContent: string | undefined
  private maxFileSize: number
  private workbook: XLSX.WorkBook | undefined
  private xlsx: XlsxModule | undefined

  constructor(filePath: string, maxFileSize: number) {
    super(filePath)
    this.maxFileSize = maxFileSize
  }

  protected getFileDescription(): string | undefined {
    return 'Excel File'
  }

  private async loadWorkbook(): Promise<XLSX.WorkBook | undefined> {
    if (!this.workbook) {
      const stats = await fs.stat(this.filePath)
      if (stats.size <= this.maxFileSize) {
        try {
          const XLSX = await loadXlsx()
          this.xlsx = XLSX
          const buffer = await fs.readFile(this.filePath)
          this.workbook = XLSX.read(buffer)
        } catch (error) {
          console.error('Error reading spreadsheet file:', error)
          this.fileContent = `Error processing spreadsheet file: ${(error as Error).message}`
        }
      }
    }
    return this.workbook
  }

  private generateSheetContent(sheet: XLSX.WorkSheet): string {
    const XLSX = this.xlsx!
    const range = XLSX.utils.decode_range(sheet['!ref'] || 'A1:A1')
    const rows: string[][] = []

    for (let r = range.s.r; r <= range.e.r; r++) {
      const row: string[] = []
      for (let c = range.s.c; c <= range.e.c; c++) {
        const cellAddress = XLSX.utils.encode_cell({ r, c })
        const cell = sheet[cellAddress]
        // A line break or tab inside a cell would start another row or column
        row.push(cell ? XLSX.utils.format_cell(cell).replace(/\r?\n|[\r\t]/g, ' ') : '')
      }
      rows.push(row)
    }

    return rows.map((row) => row.join('\t')).join('\n')
  }

  async getContent(): Promise<string | undefined> {
    if (this.fileContent === undefined) {
      const workbook = await this.loadWorkbook()
      if (workbook) {
        const sheets = workbook.SheetNames.map((name) => {
          const sheet = workbook.Sheets[name]
          return `Sheet: ${name}\n${this.generateSheetContent(sheet)}`
        })
        this.fileContent = sheets.join('\n\n')
      }
    }
    return this.fileContent
  }

  public async getLLMContent(): Promise<string | undefined> {
    const workbook = await this.loadWorkbook()
    if (!workbook || !this.xlsx) return this.fileContent
    const XLSX = this.xlsx

    const fileDescription = `
    # Excel File Description

    ## Basic Excel File Information
    * **Total Sheets:** ${workbook.SheetNames.length}

    ## Sheets Information\n`

    const sheetsContent = workbook.SheetNames.map((sheetName) => {
      const sheet = workbook.Sheets[sheetName]
      const range = XLSX.utils.decode_range(sheet['!ref'] || 'A1:A1')
      const totalRows = range.e.r - range.s.r + 1
      const totalCols = range.e.c - range.s.c + 1
      const preview = this.generateSheetContent(sheet).split('\n').slice(0, 10).join('\n')
      const fence = getMarkdownCodeFence(preview)

      return `
        ### Sheet: ${sheetName}
        * **Total Rows:** ${totalRows}
        * **Total Columns:** ${totalCols}

        #### Data Preview (First 10 Rows)
        ${fence}
        ${preview}
        ${fence}
      `
    }).join('\n')

    return fileDescription + sheetsContent
  }
  async getThumbnail(): Promise<string | undefined> {
    return ''
  }
}

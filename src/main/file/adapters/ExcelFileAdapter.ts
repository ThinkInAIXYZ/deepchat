import { BaseFileAdapter } from './BaseFileAdapter'
import fs from 'fs/promises'
import { unzipSync } from 'fflate'

function decodeXmlEntities(value: string): string {
  return value
    .replace(/&amp;/g, '&')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
}

function parseSharedStrings(xml: string): string[] {
  const out: string[] = []
  const siRe = /<si\b[^>]*>([\s\S]*?)<\/si>/g
  let m: RegExpExecArray | null
  while ((m = siRe.exec(xml)) !== null) {
    const tParts: string[] = []
    const tRe = /<t\b[^>]*>([\s\S]*?)<\/t>/g
    let tm: RegExpExecArray | null
    while ((tm = tRe.exec(m[1])) !== null) {
      tParts.push(decodeXmlEntities(tm[1]))
    }
    out.push(tParts.join(''))
  }
  return out
}

function parseSheetRows(xml: string, shared: string[]): string[][] {
  const rows: string[][] = []
  const rowRe = /<row\b[^>]*>([\s\S]*?)<\/row>/g
  let rm: RegExpExecArray | null
  while ((rm = rowRe.exec(xml)) !== null) {
    const row: string[] = []
    const cellRe = /<c\b([^>]*)>([\s\S]*?)<\/c>/g
    let cm: RegExpExecArray | null
    while ((cm = cellRe.exec(rm[1])) !== null) {
      const attrs = cm[1]
      const body = cm[2]
      const isShared = /\bt="s"/.test(attrs)
      const valMatch = /<v>([\s\S]*?)<\/v>/.exec(body) ?? /<t\b[^>]*>([\s\S]*?)<\/t>/.exec(body)
      const raw = valMatch ? decodeXmlEntities(valMatch[1]) : ''
      row.push(isShared ? (shared[Number(raw)] ?? '') : raw)
    }
    if (row.length > 0) rows.push(row)
  }
  return rows
}

export class ExcelFileAdapter extends BaseFileAdapter {
  private fileContent: string | undefined
  private maxFileSize: number

  constructor(filePath: string, maxFileSize: number) {
    super(filePath)
    this.maxFileSize = maxFileSize
  }

  protected getFileDescription(): string | undefined {
    return 'Excel File'
  }

  async getContent(): Promise<string | undefined> {
    if (this.fileContent !== undefined) return this.fileContent
    const stats = await fs.stat(this.filePath)
    if (stats.size > this.maxFileSize) return undefined
    try {
      const buffer = await fs.readFile(this.filePath)
      const entries = unzipSync(new Uint8Array(buffer))
      const sharedXml = entries['xl/sharedStrings.xml']
        ? Buffer.from(entries['xl/sharedStrings.xml']).toString('utf8')
        : ''
      const shared = sharedXml ? parseSharedStrings(sharedXml) : []
      const sheetKeys = Object.keys(entries)
        .filter((k) => k.startsWith('xl/worksheets/sheet') && k.endsWith('.xml'))
        .sort()
      const sections = sheetKeys.map((key, idx) => {
        const xml = Buffer.from(entries[key]).toString('utf8')
        const rows = parseSheetRows(xml, shared)
        return `Sheet: Sheet${idx + 1}\n${rows.map((r) => r.join('\t')).join('\n')}`
      })
      this.fileContent = sections.join('\n\n')
    } catch (error) {
      this.fileContent = `Error processing spreadsheet file: ${(error as Error).message}`
    }
    return this.fileContent
  }

  public async getLLMContent(): Promise<string | undefined> {
    const content = await this.getContent()
    if (!content) return undefined
    return `# Excel File Description\n\n${content}`
  }

  async getThumbnail(): Promise<string | undefined> {
    return ''
  }
}

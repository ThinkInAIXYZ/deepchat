import { BaseFileAdapter } from './BaseFileAdapter'
import fs from 'fs/promises'
import {
  PDF_LOW_TEXT_PAGE_SAMPLE_LIMIT,
  PDF_ROUTING_REVISION,
  PDF_SUBSTANTIVE_TEXT_MIN_CODE_POINTS,
  PDF_PAGE_COUNT_SANITY_LIMIT,
  type PdfEmbeddedTextCoverage
} from '@shared/types/attachment'

interface ParsedPdfData {
  numpages: number
  text: string
  info?: Record<string, string | undefined>
  pageContents?: string[]
}

function unescapePdfLiteral(value: string): string {
  return value
    .replace(/\\n/g, '\n')
    .replace(/\\r/g, '\r')
    .replace(/\\t/g, '\t')
    .replace(/\\\(/g, '(')
    .replace(/\\\)/g, ')')
    .replace(/\\\\/g, '\\')
}

function extractPdfBasicFallback(buffer: Buffer): ParsedPdfData {
  const raw = buffer.toString('latin1')
  const pageMatches = raw.match(/\/Type\s*\/Page\b/g)
  const numpages = Math.max(1, pageMatches ? pageMatches.length : 1)
  const parts: string[] = []
  const tjRe = /\(([^()\\]*(?:\\.[^()\\]*)*)\)\s*Tj/g
  let m: RegExpExecArray | null
  while ((m = tjRe.exec(raw)) !== null) {
    const t = unescapePdfLiteral(m[1]).trim()
    if (t) parts.push(t)
  }
  const tjArrRe = /\[(.*?)\]\s*TJ/gs
  const litRe = /\(([^()\\]*(?:\\.[^()\\]*)*)\)/g
  while ((m = tjArrRe.exec(raw)) !== null) {
    let line = ''
    let lm: RegExpExecArray | null
    while ((lm = litRe.exec(m[1])) !== null) {
      line += unescapePdfLiteral(lm[1])
    }
    if (line.trim()) parts.push(line)
  }
  const text = parts.join('\n')
  const pageContents = Array.from(
    { length: Math.min(numpages, PDF_PAGE_COUNT_SANITY_LIMIT) },
    (_, idx) => (idx === 0 ? text : '')
  )
  return { numpages, text, pageContents }
}

export class PdfFileAdapter extends BaseFileAdapter {
  private fileContent: string | undefined
  private maxFileSize: number
  private pdfData: ParsedPdfData | undefined
  private textCoverage: PdfEmbeddedTextCoverage | undefined
  private pdfLoadPromise: Promise<ParsedPdfData | undefined> | undefined

  constructor(filePath: string, maxFileSize: number) {
    super(filePath)
    this.maxFileSize = maxFileSize
  }

  protected getFileDescription(): string | undefined {
    return 'PDF Document'
  }

  private loadPdfData(): Promise<ParsedPdfData | undefined> {
    this.pdfLoadPromise ??= this.readPdfData().catch((error) => {
      console.error('Error reading PDF:', error)
      return undefined
    })
    return this.pdfLoadPromise
  }

  private async readPdfData(): Promise<ParsedPdfData | undefined> {
    const stats = await fs.stat(this.filePath)
    if (stats.size > this.maxFileSize) return undefined
    const buffer = await fs.readFile(this.filePath)
    const parsed = extractPdfBasicFallback(buffer)
    this.pdfData = parsed
    this.textCoverage = buildPdfEmbeddedTextCoverage(parsed.numpages, parsed.pageContents ?? [])
    return this.pdfData
  }

  public async getTextCoverage(): Promise<PdfEmbeddedTextCoverage | undefined> {
    await this.loadPdfData()
    return this.textCoverage
      ? { ...this.textCoverage, lowTextPageSamples: [...this.textCoverage.lowTextPageSamples] }
      : undefined
  }

  private convertTextToMarkdown(text: string): string {
    return text.trim()
  }

  public async getPageContent(pageNumber: number): Promise<string | undefined> {
    const pdfData = await this.loadPdfData()
    if (!pdfData || !pdfData.pageContents) return undefined
    const pageIndex = pageNumber - 1
    if (pageIndex < 0 || pageIndex >= pdfData.pageContents.length) return undefined
    return pdfData.pageContents[pageIndex]
  }

  public async getPageMarkdown(pageNumber: number): Promise<string | undefined> {
    const pageContent = await this.getPageContent(pageNumber)
    return pageContent ? this.convertTextToMarkdown(pageContent) : undefined
  }

  public async getAllPagesMarkdown(): Promise<string[] | undefined> {
    const pdfData = await this.loadPdfData()
    if (!pdfData || !pdfData.pageContents) return undefined
    return pdfData.pageContents.map((pageContent) => this.convertTextToMarkdown(pageContent))
  }

  async getContent(): Promise<string | undefined> {
    if (this.fileContent === undefined) {
      const pdfData = await this.loadPdfData()
      if (pdfData) {
        this.fileContent =
          pdfData.pageContents && pdfData.pageContents.length > 0
            ? pdfData.pageContents.join('\n\n--- Page Separator ---\n\n')
            : pdfData.text
      }
    }
    return this.fileContent
  }

  public async getLLMContent(): Promise<string | undefined> {
    const pdfData = await this.loadPdfData()
    if (!pdfData) return undefined
    const allPagesMarkdown = (pdfData.pageContents ?? [pdfData.text])
      .map(
        (pageContent, index) => `## Page ${index + 1}\n\n${this.convertTextToMarkdown(pageContent)}`
      )
      .join('\n\n---\n\n')
    return `# PDF file description\n\n* **Total pages:** ${pdfData.numpages}\n\n${allPagesMarkdown}`
  }

  async getThumbnail(): Promise<string | undefined> {
    return ''
  }
}

export function buildPdfEmbeddedTextCoverage(
  pageCount: number,
  pageTexts: readonly string[]
): PdfEmbeddedTextCoverage | undefined {
  if (
    !Number.isSafeInteger(pageCount) ||
    pageCount <= 0 ||
    pageCount > PDF_PAGE_COUNT_SANITY_LIMIT
  ) {
    return undefined
  }
  let substantivePageCount = 0
  let hasEmbeddedText = false
  const lowTextPageSamples: number[] = []

  for (let pageIndex = 0; pageIndex < pageCount; pageIndex += 1) {
    const nonWhitespaceCodePoints = countNonWhitespaceCodePoints(
      pageTexts[pageIndex] ?? '',
      PDF_SUBSTANTIVE_TEXT_MIN_CODE_POINTS
    )
    hasEmbeddedText ||= nonWhitespaceCodePoints > 0
    if (nonWhitespaceCodePoints >= PDF_SUBSTANTIVE_TEXT_MIN_CODE_POINTS) {
      substantivePageCount += 1
    } else if (lowTextPageSamples.length < PDF_LOW_TEXT_PAGE_SAMPLE_LIMIT) {
      lowTextPageSamples.push(pageIndex + 1)
    }
  }

  return {
    routingRevision: PDF_ROUTING_REVISION,
    pageCount,
    substantivePageCount,
    lowTextPageCount: pageCount - substantivePageCount,
    lowTextPageSamples,
    hasEmbeddedText
  }
}

function countNonWhitespaceCodePoints(text: string, limit: number): number {
  let count = 0
  for (const character of text) {
    if (character !== '\u0000' && /\S/u.test(character)) {
      count += 1
      if (count >= limit) break
    }
  }
  return count
}

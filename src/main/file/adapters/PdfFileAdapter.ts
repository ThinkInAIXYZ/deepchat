import { BaseFileAdapter } from './BaseFileAdapter'
import fs from 'fs/promises'
import { getMarkdownCodeFence } from './markdownFence'
import { PDF_PAGE_SEPARATOR } from '@/utils/strings'
import type { Result as PdfParseResult } from 'pdf-parse-new'
import {
  PDF_LOW_TEXT_PAGE_SAMPLE_LIMIT,
  PDF_ROUTING_REVISION,
  PDF_SUBSTANTIVE_TEXT_MIN_CODE_POINTS,
  PDF_PAGE_COUNT_SANITY_LIMIT,
  type PdfEmbeddedTextCoverage
} from '@shared/types/attachment'

export class PdfFileAdapter extends BaseFileAdapter {
  private fileContent: string | undefined
  private maxFileSize: number
  private pdfData: (PdfParseResult & { pageContents?: string[] }) | undefined
  private textCoverage: PdfEmbeddedTextCoverage | undefined
  private pdfLoadPromise:
    | Promise<(PdfParseResult & { pageContents?: string[] }) | undefined>
    | undefined

  constructor(filePath: string, maxFileSize: number) {
    super(filePath)
    this.maxFileSize = maxFileSize
  }

  protected getFileDescription(): string | undefined {
    return 'PDF Document'
  }

  private loadPdfData(): Promise<(PdfParseResult & { pageContents?: string[] }) | undefined> {
    this.pdfLoadPromise ??= this.readPdfData().catch((error) => {
      console.error('Error reading PDF:', error)
      return undefined
    })
    return this.pdfLoadPromise
  }

  private async readPdfData(): Promise<(PdfParseResult & { pageContents?: string[] }) | undefined> {
    const stats = await fs.stat(this.filePath)
    if (stats.size > this.maxFileSize) return undefined
    const buffer = await fs.readFile(this.filePath)

    const pageTexts: string[] = []
    const renderOptions = {
      verbosityLevel: 0 as 0 | 5 | undefined,
      pageTexts,
      normalizeWhitespace: false,
      disableCombineTextItems: false,
      pagerender: function (pageData: any) {
        const pageIndex =
          Number.isSafeInteger(pageData?.pageNumber) && pageData.pageNumber > 0
            ? pageData.pageNumber - 1
            : pageTexts.length
        const renderOptions = {
          normalizeWhitespace: false,
          disableCombineTextItems: false
        }
        return pageData.getTextContent(renderOptions).then(function (textContent: any) {
          let lastY: number | null = null
          let text = ''

          for (const item of textContent.items) {
            if (lastY === null || Math.abs(lastY - item.transform[5]) > 5) {
              if (text) text += '\n'
              lastY = item.transform[5]
            } else if (text && !text.endsWith(' ')) {
              text += ' '
            }
            text += item.str
          }

          pageTexts[pageIndex] = text
          return text
        })
      }
    }

    try {
      const { default: pdfParse } = await import('pdf-parse-new')
      this.pdfData = await pdfParse(buffer, renderOptions)
      const normalizedPageTexts =
        Number.isSafeInteger(this.pdfData.numpages) &&
        this.pdfData.numpages > 0 &&
        this.pdfData.numpages <= PDF_PAGE_COUNT_SANITY_LIMIT
          ? Array.from(
              { length: this.pdfData.numpages },
              (_, pageIndex) => pageTexts[pageIndex] ?? ''
            )
          : pageTexts
      this.pdfData.pageContents = normalizedPageTexts
      this.textCoverage = buildPdfEmbeddedTextCoverage(this.pdfData.numpages, normalizedPageTexts)
      return this.pdfData
    } catch (error) {
      console.error('Error parsing PDF:', error)
      return undefined
    }
  }

  public async getTextCoverage(): Promise<PdfEmbeddedTextCoverage | undefined> {
    await this.loadPdfData()
    return this.textCoverage
      ? { ...this.textCoverage, lowTextPageSamples: [...this.textCoverage.lowTextPageSamples] }
      : undefined
  }

  private convertTextToMarkdown(text: string): string {
    const lines = text.split('\n')
    const paragraphs: string[] = []
    let currentParagraph = ''

    for (const line of lines) {
      const trimmedLine = line.trim()

      if (!trimmedLine && currentParagraph) {
        paragraphs.push(currentParagraph)
        currentParagraph = ''
        continue
      }

      if (trimmedLine) {
        if (currentParagraph) {
          const lastChar = currentParagraph[currentParagraph.length - 1]
          const firstChar = trimmedLine[0]

          if (
            (lastChar === '.' || lastChar === '?' || lastChar === '!') &&
            firstChar === firstChar.toUpperCase() &&
            /[a-zA-Z]/.test(firstChar)
          ) {
            paragraphs.push(currentParagraph)
            currentParagraph = trimmedLine
          } else {
            currentParagraph += ' ' + trimmedLine
          }
        } else {
          currentParagraph = trimmedLine
        }
      }
    }

    if (currentParagraph) {
      paragraphs.push(currentParagraph)
    }

    const markdownParagraphs = paragraphs.map((paragraph) => {
      if (!paragraph.trim()) return ''

      if (paragraph.length < 100) {
        if (paragraph === paragraph.toUpperCase() && paragraph.length < 50) {
          return `# ${paragraph}`
        }

        if (paragraph.endsWith(':') && !paragraph.includes('.')) {
          return `## ${paragraph}`
        }

        if (paragraph.length < 60 && !/[.,:;?!]$/.test(paragraph) && /^[A-Z0-9]/.test(paragraph)) {
          return `### ${paragraph}`
        }
      }

      if (/^\d+\.?\s/.test(paragraph)) {
        return paragraph.replace(/^(\d+)\.?\s/, '$1. ')
      }

      if (/^[•\-*]\s/.test(paragraph)) {
        return paragraph.replace(/^[•\-*]\s/, '* ')
      }

      if (paragraph.includes('\t') || /\s{3,}/.test(paragraph)) {
        const fence = getMarkdownCodeFence(paragraph)
        return fence + '\n' + paragraph + '\n' + fence
      }

      return paragraph
    })

    return markdownParagraphs.filter((p) => p).join('\n\n')
  }

  public async getPageContent(pageNumber: number): Promise<string | undefined> {
    const pdfData = await this.loadPdfData()
    if (!pdfData || !pdfData.pageContents) return undefined

    const pageIndex = pageNumber - 1
    if (pageIndex < 0 || pageIndex >= pdfData.pageContents.length) {
      return undefined
    }

    return pdfData.pageContents[pageIndex]
  }

  public async getPageMarkdown(pageNumber: number): Promise<string | undefined> {
    const pageContent = await this.getPageContent(pageNumber)
    if (!pageContent) return undefined

    return this.convertTextToMarkdown(pageContent)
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
        if (pdfData.pageContents && pdfData.pageContents.length > 0) {
          this.fileContent = pdfData.pageContents.join(PDF_PAGE_SEPARATOR)
        } else {
          this.fileContent = pdfData.text
        }
      }
    }
    return this.fileContent
  }

  public async getLLMContent(): Promise<string | undefined> {
    const pdfData = await this.loadPdfData()
    if (!pdfData) return undefined

    let allPagesMarkdown = ''
    if (pdfData.pageContents) {
      const markdownPages = pdfData.pageContents.map((pageContent, index) => {
        const pageNumber = index + 1
        const pageMarkdown = this.convertTextToMarkdown(pageContent)
        return `## Page ${pageNumber}\n\n${pageMarkdown}`
      })

      allPagesMarkdown = markdownPages.join('\n\n---\n\n')
    } else {
      allPagesMarkdown = this.convertTextToMarkdown(pdfData.text)
    }

    const fileDescription = `
      # PDF file description

      ## Basic PDF file information
      * **Total pages:** ${pdfData.numpages}
      * **PDF version:** ${pdfData.info?.PDFFormatVersion || 'Unknown'}
      * **PDF generator:** ${pdfData.info?.Producer || 'Unknown'}
      * **PDF creator:** ${pdfData.info?.Creator || 'Unknown'}

      ## PDF content (page by page)
      ${allPagesMarkdown}
`
    return fileDescription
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

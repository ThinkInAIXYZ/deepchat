import { BaseFileAdapter } from './BaseFileAdapter'
import fs from 'fs/promises'
import TurndownService from 'turndown'
import { getMarkdownCodeFence } from './markdownFence'

export class DocFileAdapter extends BaseFileAdapter {
  private fileContent: string | undefined
  private maxFileSize: number
  private htmlContent: string | undefined
  private documentError: string | undefined
  private turndownService: TurndownService

  constructor(filePath: string, maxFileSize: number) {
    super(filePath)
    this.maxFileSize = maxFileSize
    this.turndownService = new TurndownService({
      headingStyle: 'atx',
      codeBlockStyle: 'fenced'
    })
  }

  protected getFileDescription(): string | undefined {
    return 'Word Document'
  }

  private async loadDocumentContent(): Promise<string | undefined> {
    if (!this.htmlContent) {
      const stats = await fs.stat(this.filePath)
      if (stats.size <= this.maxFileSize) {
        const buffer = await fs.readFile(this.filePath)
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

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

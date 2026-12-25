import { BaseFileAdapter } from './BaseFileAdapter'
import fs from 'fs/promises'
import { unzipSync } from 'fflate'

function extractDocxXmlText(xml: string): string {
  return xml
    .replace(/<w:tab[^>]*\/>/g, '\t')
    .replace(/<w:br[^>]*\/>/g, '\n')
    .replace(/<\/w:p>/g, '\n')
    .replace(/<\/w:tr>/g, '\n')
    .replace(/<\/w:tc>/g, '\t')
    .replace(/<[^>]+>/g, '')
    .replace(/&amp;/g, '&')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .trim()
}

export class DocFileAdapter extends BaseFileAdapter {
  private fileContent: string | undefined
  private maxFileSize: number

  constructor(filePath: string, maxFileSize: number) {
    super(filePath)
    this.maxFileSize = maxFileSize
  }

  protected getFileDescription(): string | undefined {
    return 'Word Document'
  }

  async getContent(): Promise<string | undefined> {
    if (this.fileContent !== undefined) return this.fileContent
    const stats = await fs.stat(this.filePath)
    if (stats.size > this.maxFileSize) return undefined
    try {
      const buffer = await fs.readFile(this.filePath)
      const entries = unzipSync(new Uint8Array(buffer))
      const docXmlBytes = entries['word/document.xml']
      if (!docXmlBytes) {
        this.fileContent = buffer.toString('utf8')
      } else {
        this.fileContent = extractDocxXmlText(Buffer.from(docXmlBytes).toString('utf8'))
      }
    } catch (error) {
      this.fileContent = `Error processing Word document: ${(error as Error).message}`
    }
    return this.fileContent
  }

  public async getLLMContent(): Promise<string | undefined> {
    const content = await this.getContent()
    if (!content) return undefined
    return `# Word Document Description\n\n## Document Content\n\n${content}`
  }

  async getThumbnail(): Promise<string | undefined> {
    return ''
  }
}

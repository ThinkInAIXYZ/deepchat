import { BaseFileAdapter } from './BaseFileAdapter'
import fs from 'fs/promises'
import path from 'path'
import { unzip } from 'fflate'
import { parseStringPromise } from 'xml2js'
import { getMarkdownCodeFence } from './markdownFence'

type XmlNode = {
  '#name': string
  _?: string
  $$?: XmlNode[]
}

const PARAGRAPHS = new Set(['text:p', 'text:h'])
// Comments and image descriptions sit inside a paragraph but are not part of its sentence
const ANCHORED_BLOCKS = new Set(['office:annotation', 'svg:title', 'svg:desc'])

export class OpenDocumentFileAdapter extends BaseFileAdapter {
  private fileContent: string | undefined
  private maxFileSize: number
  private textDecoder = new TextDecoder()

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

  // Collects one line per paragraph or heading, in document order
  private collectLines(node: XmlNode, lines: string[] = []): string[] {
    if (node['#name'] === '__text__') {
      const value = node._?.trim()
      if (value) {
        lines.push(value)
      }
    } else if (PARAGRAPHS.has(node['#name'])) {
      // Reserve the line first so that blocks anchored in the paragraph come after it
      const index = lines.push('') - 1
      lines[index] = this.paragraphText(node, lines).trim()
    } else {
      node.$$?.forEach((child) => this.collectLines(child, lines))
    }
    return lines
  }

  private paragraphText(node: XmlNode, lines: string[]): string {
    let text = ''
    for (const child of node.$$ ?? []) {
      const name = child['#name']
      if (name === '__text__') {
        text += child._?.replace(/\s+/g, ' ') ?? ''
      } else if (name === 'text:s') {
        text += ' '
      } else if (name === 'text:tab') {
        text += '\t'
      } else if (name === 'text:line-break') {
        text += '\n'
      } else if (PARAGRAPHS.has(name) || ANCHORED_BLOCKS.has(name)) {
        this.collectLines(child, lines)
      } else {
        text += this.paragraphText(child, lines)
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

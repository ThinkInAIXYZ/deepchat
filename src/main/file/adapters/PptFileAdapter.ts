import { BaseFileAdapter } from './BaseFileAdapter'
import fs from 'fs/promises'
import path from 'path'
import { unzip, type Unzipped } from 'fflate'
import { parseStringPromise } from 'xml2js'
import { getMarkdownCodeFence } from './markdownFence'

type XmlNode = {
  '#name': string
  _?: string
  $$?: XmlNode[]
}

export class PptFileAdapter extends BaseFileAdapter {
  private fileContent: string | undefined
  private maxFileSize: number
  private textDecoder = new TextDecoder()

  constructor(filePath: string, maxFileSize: number) {
    super(filePath)
    this.maxFileSize = maxFileSize
  }

  protected getFileDescription(): string | undefined {
    return 'PowerPoint Presentation'
  }

  private async unzipPresentation(): Promise<Array<{ name: string; content: Uint8Array }>> {
    const fileBuffer = await fs.readFile(this.filePath)
    const zipBuffer = new Uint8Array(
      fileBuffer.buffer,
      fileBuffer.byteOffset,
      fileBuffer.byteLength
    )

    const files = await new Promise<Unzipped>((resolve, reject) => {
      unzip(zipBuffer, (error, result) => (error ? reject(error) : resolve(result)))
    })
    const slideNames =
      (await this.getPresentationOrder(files)) ??
      Object.keys(files).filter((name) => /ppt\/slides\/slide\d+\.xml/.test(name))
    return slideNames.map((name) => ({ name, content: files[name] }))
  }

  // Part names and their order in the archive do not say how the slides are arranged, so follow
  // the slide list of the presentation. Returns undefined when that list cannot be resolved.
  private async getPresentationOrder(files: Unzipped): Promise<string[] | undefined> {
    try {
      const [presentation, relationships] = await Promise.all(
        ['ppt/presentation.xml', 'ppt/_rels/presentation.xml.rels'].map((name) =>
          parseStringPromise(this.textDecoder.decode(files[name]))
        )
      )
      const targets = new Map<string, string>(
        relationships.Relationships.Relationship.map(
          ({ $ }: { $: { Id: string; Target: string } }) => [
            $.Id,
            path.posix.resolve('/ppt', $.Target).slice(1)
          ]
        )
      )
      const names: Array<string | undefined> = presentation['p:presentation']['p:sldIdLst'][0][
        'p:sldId'
      ].map(({ $ }: { $: Record<string, string> }) => targets.get($['r:id']))
      return names.every((name): name is string => !!name && !!files[name]) ? names : undefined
    } catch {
      return undefined
    }
  }

  // Returns one line per paragraph or table row, in slide order
  private async readSlideText(content: Uint8Array): Promise<string[]> {
    // The default result groups children by tag name, which loses the order of the shapes
    const slide: XmlNode = await parseStringPromise(this.textDecoder.decode(content), {
      explicitRoot: false,
      explicitChildren: true,
      preserveChildrenOrder: true,
      charsAsChildren: true,
      includeWhiteChars: true
    })
    return this.collectLines(slide).filter((line) => line.trim().length > 0)
  }

  private collectLines(node: XmlNode): string[] {
    if (node['#name'] === 'a:tbl') {
      const rows = this.tableRows(node)
      // A table with one column is a text box: keep its paragraphs
      if (rows.some((row) => row.length > 1)) return rows.map((row) => row.join('\t'))
    }
    return node['#name'] === 'a:p'
      ? [this.paragraphText(node)]
      : (node.$$ ?? []).flatMap((child) => this.collectLines(child))
  }

  private tableRows(table: XmlNode): string[][] {
    const children = (node: XmlNode, name: string) =>
      (node.$$ ?? []).filter((child) => child['#name'] === name)
    // A line break or tab inside a cell would start another row or column
    return children(table, 'a:tr').map((row) =>
      children(row, 'a:tc').map((cell) =>
        this.collectLines(cell).join(' ').replace(/\s+/g, ' ').trim()
      )
    )
  }

  private paragraphText(node: XmlNode): string {
    if (node['#name'] === 'a:br') return '\n'
    const isText = node['#name'] === 'a:t'
    return (node.$$ ?? [])
      .map((child) => (isText ? (child._ ?? '') : this.paragraphText(child)))
      .join('')
  }

  async getContent(): Promise<string | undefined> {
    if (this.fileContent === undefined) {
      try {
        const stats = await fs.stat(this.filePath)

        if (stats.size > this.maxFileSize) {
          return `File too large to process (${stats.size} bytes, max: ${this.maxFileSize} bytes)`
        }

        const slideFiles = await this.unzipPresentation()
        const slidesText: string[] = []

        for (let i = 0; i < slideFiles.length; i++) {
          const file = slideFiles[i]
          const textLines = await this.readSlideText(file.content)

          slidesText.push(`Slide ${i + 1}:\n${textLines.join('\n')}`)
        }

        this.fileContent = slidesText.join('\n\n')

        if (slidesText.length === 0) {
          this.fileContent = 'No slides found in the presentation.'
        }
      } catch (error) {
        console.error('Error extracting text from PowerPoint:', error)
        this.fileContent = `Error processing PowerPoint file: ${(error as Error).message}`
      }
    }

    return this.fileContent
  }

  public async getLLMContent(): Promise<string | undefined> {
    try {
      const stats = await fs.stat(this.filePath)

      if (stats.size > this.maxFileSize) {
        return `File too large to process (${stats.size} bytes, max: ${this.maxFileSize} bytes)`
      }

      const slideFiles = await this.unzipPresentation()

      const fileDescription = `
      # PowerPoint Presentation Description

      ## Basic PowerPoint Presentation Information
      * **Total Slides:** ${slideFiles.length}

      ## Slides Information\n`

      const slidesContent = await Promise.all(
        slideFiles.map(async (file, index) => {
          const textLines = await this.readSlideText(file.content)
          const fence = getMarkdownCodeFence(textLines.join('\n'))

          return `### Slide ${index + 1}
${fence}
${textLines.join('\n')}
${fence}
`
        })
      )

      return fileDescription + slidesContent.join('\n')
    } catch (error) {
      console.error('Error generating LLM content for PowerPoint:', error)
      return `Error processing PowerPoint file: ${(error as Error).message}`
    }
  }

  async getThumbnail(): Promise<string | undefined> {
    return ''
  }
}

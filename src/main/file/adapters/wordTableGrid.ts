import { unzip, zip, type Unzipped } from 'fflate'

const ROW_TAGS = /<(\/?)([\w.-]+:)?(trPr|trPrChange|gridBefore)(?=[\s/>])([^>]*)>/g

// A row can start after the first column of its table. Word stores this as the number of columns it
// skips, which mammoth ignores, so the cells of the row would move to the left. An empty cell in
// place of the skipped columns keeps them where they are.
export async function fillSkippedTableCells(docx: Buffer): Promise<Buffer> {
  try {
    const xmlFiles = await unzipFiles(docx, (name) => name.endsWith('.xml'))
    const changed: Unzipped = {}
    for (const [name, data] of Object.entries(xmlFiles)) {
      const content = Buffer.from(data.buffer, data.byteOffset, data.byteLength)
      if (content.includes('gridBefore')) {
        changed[name] = Buffer.from(addCells(content.toString('utf8')), 'utf8')
      }
    }
    if (Object.keys(changed).length === 0) return docx

    const files = { ...(await unzipFiles(docx)), ...changed }
    return await new Promise<Buffer>((resolve, reject) => {
      // Only read once, so it isn't worth compressing
      zip(files, { level: 0 }, (error, data) =>
        error ? reject(error) : resolve(Buffer.from(data))
      )
    })
  } catch {
    // Leave it to mammoth to report a file that can't be read
    return docx
  }
}

function unzipFiles(docx: Buffer, filter?: (name: string) => boolean): Promise<Unzipped> {
  return new Promise((resolve, reject) => {
    unzip(docx, { filter: ({ name }) => filter?.(name) ?? true }, (error, files) =>
      error ? reject(error) : resolve(files)
    )
  })
}

function addCells(xml: string): string {
  let skipped = 0
  // The properties a row had before a tracked change are inside its current ones
  let inOldProperties = false

  return xml.replace(ROW_TAGS, (tag, closing, prefix = '', name, attributes: string) => {
    if (name === 'trPrChange') {
      inOldProperties = !closing && !attributes.endsWith('/')
    } else if (inOldProperties) {
      return tag
    } else if (name === 'gridBefore') {
      skipped = Number(/val\s*=\s*["'](\d+)["']/.exec(attributes)?.[1] ?? 0)
    } else if (closing && skipped > 0) {
      const width = `<${prefix}tcPr><${prefix}gridSpan ${prefix}val="${skipped}"/></${prefix}tcPr>`
      skipped = 0
      return `${tag}<${prefix}tc>${width}<${prefix}p/></${prefix}tc>`
    }
    return tag
  })
}

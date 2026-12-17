import fs from 'fs/promises'
import os from 'os'
import path from 'path'
import { zipSync, strToU8 } from 'fflate'
import sharp from 'sharp'
import { afterEach, describe, expect, it } from 'vitest'
import { CsvFileAdapter } from '../../../src/main/file/adapters/CsvFileAdapter'
import { ImageFileAdapter } from '../../../src/main/file/adapters/ImageFileAdapter'
import { OpenDocumentFileAdapter } from '../../../src/main/file/adapters/OpenDocumentFileAdapter'
import { RtfFileAdapter } from '../../../src/main/file/adapters/RtfFileAdapter'

describe('file adapters', () => {
  const tempDirs: string[] = []

  afterEach(async () => {
    await Promise.all(tempDirs.map((dir) => fs.rm(dir, { recursive: true, force: true })))
    tempDirs.length = 0
  })

  async function createTempFile(name: string, content: string | Buffer): Promise<string> {
    const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), 'deepchat-file-adapter-'))
    tempDirs.push(tempDir)
    const filePath = path.join(tempDir, name)
    await fs.writeFile(filePath, content)
    return filePath
  }

  it('generates table previews for TSV files', async () => {
    const filePath = await createTempFile(
      'people.tsv',
      'Name\tRole\nAda\tEngineer\nGrace\tAdmiral\n'
    )
    const adapter = new CsvFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getLLMContent()

    expect(content).toContain('* **Total Columns:** 2')
    expect(content).toContain('1. Name')
    expect(content).toContain('| Name | Role |')
    expect(content).toContain('| Ada | Engineer |')
  })

  it('keeps quoted CSV fields with commas, quotes and line breaks in one cell', async () => {
    const filePath = await createTempFile(
      'people.csv',
      '\uFEFFName,Notes,Age\r\n"Smith, John","said ""hi""\r\nthen left",42\r\nAda,plain,36\r\n'
    )
    const adapter = new CsvFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getLLMContent()

    expect(content).toContain('* **Total Rows:** 3')
    expect(content).toContain('* **Total Columns:** 3')
    expect(content).toContain('1. Name')
    expect(content).toContain('| Smith, John | said "hi" then left | 42 |')
    expect(content).toContain('| Ada | plain | 36 |')
  })

  it('keeps the whitespace inside quoted cells and counts a row whose only cell is a space', async () => {
    const filePath = await createTempFile(
      'spaces.csv',
      'Id,Note\n1,"  x  " \n2,plain \n" "\n'
    )
    const adapter = new CsvFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getLLMContent()

    expect(content).toContain('* **Total Rows:** 4')
    expect(content).toContain('| 1 |   x   |')
    expect(content).toContain('| 2 | plain |')
  })

  it('keeps reading TSV rows after a quote that is never closed', async () => {
    const filePath = await createTempFile(
      'people.tsv',
      'Name\tNotes\nAda\t"unfinished\nGrace\tEngineer\nAlan\t"two\nlines"\n'
    )
    const adapter = new CsvFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getLLMContent()

    expect(content).toContain('* **Total Rows:** 4')
    expect(content).toContain('* **Total Columns:** 2')
    expect(content).toContain('| Ada | "unfinished |')
    expect(content).toContain('| Grace | Engineer |')
    expect(content).toContain('| Alan | two lines |')
  })

  it('extracts readable text from RTF files', async () => {
    const filePath = await createTempFile('note.rtf', '{\\rtf1\\ansi Hello\\par World}')
    const adapter = new RtfFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getContent()

    expect(content).toBe('Hello\nWorld')
  })

  it('extracts text from OpenDocument content.xml', async () => {
    const archive = Buffer.from(
      zipSync({
        'content.xml': strToU8(`<?xml version="1.0" encoding="UTF-8"?>
          <office:document-content
            xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
            xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
            <office:body>
              <office:text>
                <text:h>Quarterly Notes</text:h>
                <text:p>Revenue increased.</text:p>
              </office:text>
            </office:body>
          </office:document-content>`)
      })
    )
    const filePath = await createTempFile('notes.odt', archive)
    const adapter = new OpenDocumentFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getContent()

    expect(content).toContain('Quarterly Notes')
    expect(content).toContain('Revenue increased.')
  })

  it('flattens transparent PNG pixels onto white when converting to JPEG', async () => {
    const pngBuffer = await sharp({
      create: {
        width: 16,
        height: 16,
        channels: 4,
        background: { r: 0, g: 0, b: 0, alpha: 0 }
      }
    })
      .png()
      .toBuffer()

    const filePath = await createTempFile('transparent.png', pngBuffer)
    const adapter = new ImageFileAdapter(filePath, 1024 * 1024)

    for (const dataUrl of [await adapter.getThumbnail(), await adapter.getLLMContent()]) {
      expect(dataUrl).toBeDefined()
      expect(dataUrl!.startsWith('data:image/jpeg;base64,')).toBe(true)

      const jpegBuffer = Buffer.from(dataUrl!.slice('data:image/jpeg;base64,'.length), 'base64')
      const { data } = await sharp(jpegBuffer).raw().toBuffer({ resolveWithObject: true })

      expect(data[0]).toBeGreaterThan(240)
      expect(data[1]).toBeGreaterThan(240)
      expect(data[2]).toBeGreaterThan(240)
    }
  })
})

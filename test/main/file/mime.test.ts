import fs from 'fs/promises'
import os from 'os'
import path from 'path'
import { afterEach, describe, expect, it } from 'vitest'
import { detectMimeType } from '../../../src/main/file/mime'

describe('detectMimeType', () => {
  const tempDirs: string[] = []

  afterEach(async () => {
    await Promise.all(tempDirs.map((dir) => fs.rm(dir, { recursive: true, force: true })))
    tempDirs.length = 0
  })

  it('treats TypeScript source files as application/typescript instead of video/mp2t', async () => {
    const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), 'deepchat-mime-'))
    tempDirs.push(tempDir)

    const filePath = path.join(tempDir, 'ipc.ts')
    await fs.writeFile(filePath, 'export const ipc = true\n', 'utf-8')

    await expect(detectMimeType(filePath)).resolves.toBe('application/typescript')
  })

  it('detects common office and document extensions by filename', async () => {
    await expect(detectMimeType('/tmp/report.docx')).resolves.toBe(
      'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
    )
    await expect(detectMimeType('/tmp/report.docm')).resolves.toBe(
      'application/vnd.ms-word.document.macroenabled.12'
    )
    await expect(detectMimeType('/tmp/sheet.xlsx')).resolves.toBe(
      'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'
    )
    await expect(detectMimeType('/tmp/deck.pptx')).resolves.toBe(
      'application/vnd.openxmlformats-officedocument.presentationml.presentation'
    )
    await expect(detectMimeType('/tmp/notes.rtf')).resolves.toBe('application/rtf')
    await expect(detectMimeType('/tmp/table.tsv')).resolves.toBe('text/tab-separated-values')
  })
})

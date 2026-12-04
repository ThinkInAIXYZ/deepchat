import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { strToU8, zipSync } from 'fflate'
import { extractSkillArchive } from '@/skill/archive'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

const temporaryDirectories: string[] = []

function createTemporaryDirectory(): string {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-skill-archive-test-'))
  temporaryDirectories.push(directory)
  return directory
}

function writeArchive(directory: string, entries: Record<string, Uint8Array>): string {
  const archivePath = path.join(directory, 'skill.zip')
  fs.writeFileSync(archivePath, zipSync(entries, { level: 9 }))
  return archivePath
}

afterEach(() => {
  for (const directory of temporaryDirectories.splice(0)) {
    fs.rmSync(directory, { recursive: true, force: true })
  }
})

describe('extractSkillArchive', () => {
  it('rejects traversal without writing outside the target', async () => {
    const root = createTemporaryDirectory()
    const archivePath = writeArchive(root, {
      '../escaped.txt': strToU8('escaped')
    })
    const target = path.join(root, 'target')

    await expect(extractSkillArchive(archivePath, target)).rejects.toThrow('invalid path')
    expect(fs.existsSync(path.join(root, 'escaped.txt'))).toBe(false)
  })

  it('rejects archives whose declared output exceeds the total limit', async () => {
    const root = createTemporaryDirectory()
    const archivePath = writeArchive(root, {
      'one.txt': new Uint8Array(8),
      'two.txt': new Uint8Array(8)
    })

    await expect(
      extractSkillArchive(archivePath, path.join(root, 'target'), {
        maxExtractedBytes: 12
      })
    ).rejects.toThrow('total extracted size limit')
  })

  it('rejects paths that create Windows alternate streams or device files', async () => {
    const root = createTemporaryDirectory()
    const archivePath = writeArchive(root, {
      'scripts/output.txt:payload': strToU8('one'),
      'NUL.txt': strToU8('two')
    })

    await expect(extractSkillArchive(archivePath, path.join(root, 'target'))).rejects.toThrow(
      'non-portable path'
    )
  })
})

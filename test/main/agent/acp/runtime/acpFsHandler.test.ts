import { describe, it, expect, beforeEach, afterEach } from 'vitest'
import * as fs from 'fs/promises'
import * as path from 'path'
import * as os from 'os'
import { AcpFsHandler } from '@/agent/acp/runtime/acpFsHandler'

describe('AcpFsHandler', () => {
  let testDir: string
  let handler: AcpFsHandler

  beforeEach(async () => {
    testDir = await fs.mkdtemp(path.join(os.tmpdir(), 'acp-fs-test-'))
    handler = new AcpFsHandler({ workspaceRoot: testDir })
  })

  afterEach(async () => {
    try {
      await fs.rm(testDir, { recursive: true, force: true })
    } catch {
    }
  })

  describe('validatePath', () => {
    it('rejects symlinks that resolve outside the workspace', async () => {
      const outsideFile = path.join(os.tmpdir(), `acp-outside-${Date.now()}.txt`)
      const linkPath = path.join(testDir, 'outside-link.txt')
      await fs.writeFile(outsideFile, 'outside')
      await fs.symlink(outsideFile, linkPath)

      try {
        await expect(
          handler.readTextFile({
            path: linkPath,
            sessionId: 'test-session'
          })
        ).rejects.toThrow(/Path escapes workspace/)
      } finally {
        await fs.unlink(outsideFile).catch(() => {})
      }
    })

  })

  describe('readTextFile', () => {
    it('rejects image files for text reads', async () => {
      const testFile = path.join(testDir, 'image.png')
      await fs.writeFile(testFile, Buffer.from([0x89, 0x50, 0x4e, 0x47]))

      await expect(
        handler.readTextFile({
          path: testFile,
          sessionId: 'test-session'
        })
      ).rejects.toThrow(/only supports text files/i)
    })

  })

  describe('writeTextFile', () => {
    it('creates parent directories if missing', async () => {
      const testFile = path.join(testDir, 'nested', 'dir', 'file.txt')

      await handler.writeTextFile({
        path: testFile,
        content: 'nested content',
        sessionId: 'test-session'
      })

      const written = await fs.readFile(testFile, 'utf-8')
      expect(written).toBe('nested content')
    })

    it('rejects dangling links without creating their targets', async () => {
      const target = testDir + '-missing'
      const link = path.join(testDir, 'link')
      await fs.symlink(target, link)
      try {
        await expect(handler.writeTextFile({ path: link, content: 'text', sessionId: 'test' })).rejects.toThrow()
        await expect(fs.lstat(target)).rejects.toMatchObject({ code: 'ENOENT' })
      } finally {
        await fs.unlink(target).catch(() => {})
      }
    })

    it('rejects writes through symlinks that resolve outside the workspace', async () => {
      const outsideFile = path.join(os.tmpdir(), `acp-outside-write-${Date.now()}.txt`)
      const linkPath = path.join(testDir, 'outside-write-link.txt')
      await fs.writeFile(outsideFile, 'outside')
      await fs.symlink(outsideFile, linkPath)

      try {
        await expect(
          handler.writeTextFile({
            path: linkPath,
            content: 'should not write',
            sessionId: 'test-session'
          })
        ).rejects.toThrow(/Path escapes workspace/)
      } finally {
        await fs.unlink(outsideFile).catch(() => {})
      }
    })
  })
})

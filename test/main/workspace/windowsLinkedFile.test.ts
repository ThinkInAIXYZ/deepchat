import fs from 'node:fs'
import { afterEach, expect, it, vi } from 'vitest'
import { resolveWindowsLinkedFile } from '@/workspace/windowsLinkedFile'

vi.unmock('node:path')
vi.mock('node:fs', () => ({
  default: { lstatSync: vi.fn(), readlinkSync: vi.fn(), realpathSync: vi.fn() }
}))

afterEach(() => vi.restoreAllMocks())

it('checks chained junction targets against registered roots before accessing the share', () => {
  const local = 'C:\\project'
  const share = '\\\\files.example\\docs'
  const localLink = local + '\\alias'
  const junction = local + '\\linked'
  const links = new Map([
    [localLink, 'linked'],
    [junction, '\\\\?\\UNC\\files.example\\docs']
  ])
  const inspected: string[] = []
  vi.spyOn(fs, 'lstatSync').mockImplementation((value) => {
    inspected.push(String(value))
    return { isSymbolicLink: () => links.has(String(value)) } as fs.Stats
  })
  vi.spyOn(fs, 'readlinkSync').mockImplementation((value) => links.get(String(value))!)
  const realpath = vi.spyOn(fs, 'realpathSync').mockImplementation((value) => String(value))

  const file = localLink + '\\note.md'
  expect(resolveWindowsLinkedFile(file, [local])).toBeNull()
  expect(inspected.every((entry) => entry.startsWith(local))).toBe(true)
  expect(realpath).not.toHaveBeenCalled()

  expect(resolveWindowsLinkedFile(file, [share])).toBe(share + '\\note.md')
  links.delete(junction)
  expect(resolveWindowsLinkedFile(file, [local])).toBe(junction + '\\note.md')
})

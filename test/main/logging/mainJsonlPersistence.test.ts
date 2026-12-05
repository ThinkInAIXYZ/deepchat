import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { MainJsonlPersistence } from '@/logging/mainJsonlPersistence'
import { MAX_MAIN_LOG_RECORD_BYTES } from '@/logging/mainLogger'

const fs = await vi.importActual<typeof import('node:fs')>('node:fs')
const temporaryDirectories: string[] = []
const persistenceInstances: MainJsonlPersistence[] = []
const MAX_FILE_BYTES = 10 * 1024 * 1024
const IDENTITY_RECHECK_INTERVAL = 64

afterEach(() => {
  for (const persistence of persistenceInstances.splice(0)) persistence.disable()
  for (const directory of temporaryDirectories.splice(0)) {
    fs.rmSync(directory, { recursive: true, force: true })
  }
})

function createUserData(): string {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-main-log-'))
  temporaryDirectories.push(directory)
  return directory
}

function createPersistence(userData: string, overrides: Record<string, unknown> = {}) {
  const persistence = new MainJsonlPersistence({
    getUserDataPath: () => userData,
    fs: { ...fs, ...overrides } as never
  })
  persistenceInstances.push(persistence)
  return persistence
}

function writeCompleteFileAtLimit(filePath: string): void {
  const descriptor = fs.openSync(filePath, 'w')
  try {
    fs.ftruncateSync(descriptor, MAX_FILE_BYTES)
    fs.writeSync(descriptor, Buffer.from('\n'), 0, 1, MAX_FILE_BYTES - 1)
  } finally {
    fs.closeSync(descriptor)
  }
}

function validLine(seq = 1): string {
  return JSON.stringify({
    v: 1,
    ts: '2026-08-10T12:34:56.789Z',
    seq,
    level: 'info',
    event: 'app.shutdown.started',
    process: 'main',
    processInstanceId: '3f70b2a5-b28b-4786-8e45-e50ec018a02f',
    appVersion: '1.2.3',
    context: { reason: 'app_quit' }
  })
}

describe('MainJsonlPersistence', () => {
  it('requests owner-only permissions when creating the log directory', () => {
    const userData = createUserData()
    const mkdirSync = vi.fn((...args: Parameters<typeof fs.mkdirSync>) => fs.mkdirSync(...args))
    const persistence = createPersistence(userData, { mkdirSync })

    expect(persistence.enable()).toBe(true)
    expect(mkdirSync).toHaveBeenCalledWith(path.join(userData, 'logs'), {
      recursive: true,
      mode: 0o700
    })
  })

  it.skipIf(process.platform === 'win32')(
    'tightens permissions on an existing log directory and active file',
    () => {
      const userData = createUserData()
      const logDirectory = path.join(userData, 'logs')
      const activePath = path.join(logDirectory, 'main.jsonl')
      fs.mkdirSync(logDirectory, { recursive: true })
      fs.chmodSync(logDirectory, 0o755)
      fs.writeFileSync(activePath, `${validLine()}\n`)
      fs.chmodSync(activePath, 0o644)
      const persistence = createPersistence(userData)

      expect(persistence.enable()).toBe(true)
      expect(fs.statSync(logDirectory).mode & 0o777).toBe(0o700)
      expect(fs.statSync(activePath).mode & 0o777).toBe(0o600)
    }
  )

  it('recovers after a bounded scan of an oversized incomplete tail', () => {
    const userData = createUserData()
    const activePath = path.join(userData, 'logs/main.jsonl')
    const oversizedFileBytes = MAX_FILE_BYTES + 1
    fs.mkdirSync(path.dirname(activePath), { recursive: true })
    const descriptor = fs.openSync(activePath, 'w')
    try {
      fs.ftruncateSync(descriptor, oversizedFileBytes)
    } finally {
      fs.closeSync(descriptor)
    }
    fs.writeFileSync(path.join(userData, 'logs/main.old.jsonl'), `${validLine(99)}\n`)
    const readSync = vi.fn(
      (
        fd: number,
        buffer: NodeJS.ArrayBufferView,
        offset: number,
        length: number,
        position: number | null
      ) => fs.readSync(fd, buffer, offset, length, position)
    )
    const persistence = createPersistence(userData, { readSync })

    expect(persistence.enable()).toBe(true)
    expect(readSync.mock.calls.reduce((total, call) => total + call[3], 0)).toBeLessThanOrEqual(
      MAX_MAIN_LOG_RECORD_BYTES + 2
    )
    expect(fs.statSync(path.join(userData, 'logs/main.old.jsonl')).size).toBe(oversizedFileBytes)
    expect(fs.existsSync(activePath)).toBe(false)

    expect(persistence.write('info', validLine())).toBe('written')
    persistence.disable()
    const restarted = createPersistence(userData)
    expect(restarted.enable()).toBe(true)
    expect(restarted.write('info', validLine(2))).toBe('written')
    expect(fs.readFileSync(activePath, 'utf8')).toBe(`${validLine()}\n${validLine(2)}\n`)
  })

  it.each([
    { tailBytes: MAX_MAIN_LOG_RECORD_BYTES - 1, repairedInPlace: true },
    { tailBytes: MAX_MAIN_LOG_RECORD_BYTES, repairedInPlace: false },
    { tailBytes: MAX_MAIN_LOG_RECORD_BYTES + 1, repairedInPlace: false }
  ])(
    'handles an incomplete tail of $tailBytes bytes at the repair boundary',
    ({ tailBytes, repairedInPlace }) => {
      const userData = createUserData()
      const activePath = path.join(userData, 'logs/main.jsonl')
      const prefix = Buffer.from(`${validLine()}\n`)
      const original = Buffer.concat([prefix, Buffer.alloc(tailBytes, 0x78)])
      fs.mkdirSync(path.dirname(activePath), { recursive: true })
      fs.writeFileSync(activePath, original)
      const persistence = createPersistence(userData)

      expect(persistence.enable()).toBe(true)
      if (repairedInPlace) {
        expect(fs.readFileSync(activePath)).toEqual(prefix)
      } else {
        expect(fs.existsSync(activePath)).toBe(false)
        const archived = fs.readFileSync(path.join(userData, 'logs/main.old.jsonl'))
        expect(archived).toEqual(original)
        expect(JSON.parse(archived.subarray(0, prefix.length - 1).toString('utf8'))).toMatchObject({
          v: 1,
          seq: 1
        })
      }
    }
  )

  it.each([MAX_MAIN_LOG_RECORD_BYTES, MAX_MAIN_LOG_RECORD_BYTES + 1])(
    'preserves and rejects a %i-byte incomplete tail without a complete prefix',
    (tailBytes) => {
      const userData = createUserData()
      const activePath = path.join(userData, 'logs/main.jsonl')
      const original = Buffer.alloc(tailBytes, 0x78)
      fs.mkdirSync(path.dirname(activePath), { recursive: true })
      fs.writeFileSync(activePath, original)
      const persistence = createPersistence(userData)

      expect(persistence.enable()).toBe(true)
      expect(fs.existsSync(activePath)).toBe(false)
      expect(fs.readFileSync(path.join(userData, 'logs/main.old.jsonl'))).toEqual(original)
    }
  )

  it('stops writing an orphan descriptor after a bounded identity recheck', () => {
    const userData = createUserData()
    const logDirectory = path.join(userData, 'logs')
    const activePath = path.join(logDirectory, 'main.jsonl')
    const parkedPath = path.join(logDirectory, 'parked.jsonl')
    const replacementContents = `${validLine(999)}\n`
    const persistence = createPersistence(userData)
    expect(persistence.enable()).toBe(true)
    expect(persistence.write('info', validLine())).toBe('written')
    fs.renameSync(activePath, parkedPath)
    fs.writeFileSync(activePath, replacementContents)

    for (let seq = 2; seq <= IDENTITY_RECHECK_INTERVAL; seq += 1) {
      expect(persistence.write('info', validLine(seq))).toBe('written')
    }
    expect(persistence.write('info', validLine(IDENTITY_RECHECK_INTERVAL + 1))).toBe('failed')

    expect(fs.readFileSync(activePath, 'utf8')).toBe(replacementContents)
    expect(fs.readFileSync(parkedPath, 'utf8').trim().split('\n')).toHaveLength(
      IDENTITY_RECHECK_INTERVAL
    )
  })

  it('disables persistence permanently after rotation or write failure', () => {
    const userData = createUserData()
    const activePath = path.join(userData, 'logs/main.jsonl')
    const archivePath = path.join(userData, 'logs/main.old.jsonl')
    const archiveContents = '{"seq":0}\n'
    fs.mkdirSync(path.dirname(activePath), { recursive: true })
    writeCompleteFileAtLimit(activePath)
    fs.writeFileSync(archivePath, archiveContents)
    const rotationFailure = createPersistence(userData, {
      renameSync: vi.fn(() => {
        throw Object.assign(new Error('rename failed'), { code: 'EACCES' })
      })
    })
    expect(rotationFailure.enable()).toBe(true)

    expect(rotationFailure.write('info', validLine())).toBe('failed')
    expect(rotationFailure.enable()).toBe(false)
    expect(fs.statSync(activePath).size).toBe(MAX_FILE_BYTES)
    expect(fs.readFileSync(archivePath, 'utf8')).toBe(archiveContents)

    fs.rmSync(activePath)
    const writeFailure = createPersistence(userData, {
      writeSync: vi.fn(() => {
        throw Object.assign(new Error('write failed'), { code: 'EIO' })
      })
    })
    expect(writeFailure.enable()).toBe(true)
    expect(writeFailure.write('info', validLine())).toBe('failed')
    expect(writeFailure.write('info', validLine(2))).toBe('failed')
  })

  it('refuses symlinked log directories and active files', () => {
    const externalDirectory = createUserData()
    const linkedDirectoryProfile = createUserData()
    fs.symlinkSync(externalDirectory, path.join(linkedDirectoryProfile, 'logs'))
    const linkedDirectoryPersistence = createPersistence(linkedDirectoryProfile)

    expect(linkedDirectoryPersistence.enable()).toBe(false)
    expect(fs.existsSync(path.join(externalDirectory, 'main.jsonl'))).toBe(false)

    const linkedFileProfile = createUserData()
    const linkedFileDirectory = path.join(linkedFileProfile, 'logs')
    const externalFile = path.join(externalDirectory, 'external.jsonl')
    const linkedFile = path.join(linkedFileDirectory, 'main.jsonl')
    fs.mkdirSync(linkedFileDirectory)
    fs.writeFileSync(externalFile, '{"safe":true}\n')
    fs.symlinkSync(externalFile, linkedFile)
    const linkedFilePersistence = createPersistence(linkedFileProfile)

    expect(linkedFilePersistence.enable()).toBe(false)
    expect(fs.readFileSync(externalFile, 'utf8')).toBe('{"safe":true}\n')
  })

  it('rejects a file replaced by a symlink between validation and open', () => {
    const userData = createUserData()
    const externalDirectory = createUserData()
    const activePath = path.join(userData, 'logs/main.jsonl')
    const externalFile = path.join(externalDirectory, 'external.jsonl')
    const externalContents = '{"safe":true}\n'
    fs.mkdirSync(path.dirname(activePath), { recursive: true })
    fs.writeFileSync(externalFile, externalContents)
    const closeSync = vi.fn((descriptor: number) => fs.closeSync(descriptor))
    const openSync = vi.fn(
      (filePath: fs.PathLike, flags: fs.OpenMode, mode?: fs.Mode | null): number => {
        if (filePath === activePath) fs.symlinkSync(externalFile, activePath)
        return fs.openSync(filePath, flags, mode)
      }
    )
    const persistence = createPersistence(userData, {
      closeSync,
      constants: { ...fs.constants, O_NOFOLLOW: 0 },
      openSync
    })
    expect(persistence.enable()).toBe(true)
    closeSync.mockClear()

    expect(persistence.write('info', validLine())).toBe('failed')
    expect(closeSync).toHaveBeenCalledOnce()
    expect(fs.readFileSync(externalFile, 'utf8')).toBe(externalContents)
  })

  it('rejects a log directory replaced by a symlink while opening the active file', () => {
    const userData = createUserData()
    const externalDirectory = createUserData()
    const logDirectory = path.join(userData, 'logs')
    const parkedDirectory = path.join(userData, 'original-logs')
    const activePath = path.join(logDirectory, 'main.jsonl')
    const externalFile = path.join(externalDirectory, 'main.jsonl')
    const externalContents = '{"safe":true}\n'
    fs.mkdirSync(logDirectory, { recursive: true })
    fs.writeFileSync(externalFile, externalContents)
    const closeSync = vi.fn((descriptor: number) => fs.closeSync(descriptor))
    const openSync = vi.fn(
      (filePath: fs.PathLike, flags: fs.OpenMode, mode?: fs.Mode | null): number => {
        if (filePath === activePath) {
          fs.renameSync(logDirectory, parkedDirectory)
          fs.symlinkSync(externalDirectory, logDirectory)
        }
        return fs.openSync(filePath, flags, mode)
      }
    )
    const persistence = createPersistence(userData, { closeSync, openSync })
    expect(persistence.enable()).toBe(true)
    closeSync.mockClear()

    expect(persistence.write('info', validLine())).toBe('failed')
    expect(closeSync).toHaveBeenCalledOnce()
    expect(fs.readFileSync(externalFile, 'utf8')).toBe(externalContents)
  })

  it('rejects non-object JSON and physical newlines before dispatch', () => {
    const userData = createUserData()
    const persistence = createPersistence(userData)
    expect(persistence.enable()).toBe(true)

    expect(persistence.write('info', 'plain text')).toBe('rejected')
    expect(persistence.write('info', '[]')).toBe('rejected')
    expect(persistence.write('info', '{"v":1}\n{"v":2}')).toBe('rejected')
    expect(persistence.write('info', validLine())).toBe('written')
  })
})

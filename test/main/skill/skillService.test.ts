import { describe, it, expect, beforeEach, vi, Mock, afterEach } from 'vitest'
import type { SkillSettingsPort } from '@/skill/settings'
import type { SkillMetadata } from '../../../src/shared/types/skill'
import { app } from 'electron'

const DEFAULT_SKILLS_DIR = '/mock/home/.deepchat/skills'

const { newSessionActiveSkillsStore, skillSessionStatePort } = vi.hoisted(() => ({
  newSessionActiveSkillsStore: new Map<string, string[]>(),
  skillSessionStatePort: {
    hasNewSession: vi.fn(),
    getPersistedNewSessionSkills: vi.fn((conversationId: string) => {
      return newSessionActiveSkillsStore.get(conversationId) ?? []
    }),
    setPersistedNewSessionSkills: vi.fn((conversationId: string, skills: string[]) => {
      newSessionActiveSkillsStore.set(conversationId, [...skills])
    }),
    repairImportedLegacySessionSkills: vi.fn(async (conversationId: string) => {
      return newSessionActiveSkillsStore.get(conversationId) ?? []
    })
  }
}))

const discoveryWorkerMock = vi.hoisted(() => ({
  discoverSkillMetadataInWorker: vi.fn(),
  logSkillDiscoveryWorkerWarnings: vi.fn()
}))

const publishDeepchatEventMock = vi.hoisted(() => vi.fn())
const skillArchiveMock = vi.hoisted(() => ({
  extractSkillArchive: vi.fn()
}))

// Mock external dependencies
vi.mock('electron', () => ({
  app: {
    getPath: vi.fn().mockImplementation((name: string) => {
      if (name === 'home') return '/mock/home'
      if (name === 'temp') return '/mock/temp'
      return '/mock/' + name
    }),
    getAppPath: vi.fn().mockReturnValue('/mock/app'),
    isPackaged: false
  },
  shell: {
    openPath: vi.fn().mockResolvedValue('')
  }
}))

vi.mock('fs', () => {
  const fsMock = {
    existsSync: vi.fn(),
    mkdirSync: vi.fn(),
    readdirSync: vi.fn(),
    readFileSync: vi.fn(),
    writeFileSync: vi.fn(),
    openSync: vi.fn().mockReturnValue(42),
    closeSync: vi.fn(),
    chmodSync: vi.fn(),
    rmSync: vi.fn(),
    copyFileSync: vi.fn(),
    renameSync: vi.fn(),
    realpathSync: vi.fn((target: string) => target),
    lstatSync: vi.fn().mockReturnValue({
      isDirectory: () => true,
      isSymbolicLink: () => false
    }),
    statSync: vi.fn().mockReturnValue({
      isFile: () => true,
      size: 1024,
      mtimeMs: Date.now()
    }),
    mkdtempSync: vi.fn().mockReturnValue('/mock/temp/deepchat-skill-123')
  }
  // fs.promises delegates to the sync mocks so per-test sync stubs drive both code paths
  const promises = {
    stat: vi.fn(async (...args: unknown[]) => fsMock.statSync(...(args as [string]))),
    lstat: vi.fn(async (...args: unknown[]) => fsMock.lstatSync(...(args as [string]))),
    realpath: vi.fn(async (...args: unknown[]) => fsMock.realpathSync(...(args as [string]))),
    readFile: vi.fn(async (...args: unknown[]) => fsMock.readFileSync(...(args as [string]))),
    readdir: vi.fn(async (...args: unknown[]) => fsMock.readdirSync(...(args as [string]))),
    opendir: vi.fn(async (target: string) => ({
      async *[Symbol.asyncIterator]() {
        for (const entry of fsMock.readdirSync(target) ?? []) yield entry
      }
    })),
    open: vi.fn(async (target: string) => {
      const bytes = Buffer.from(fsMock.readFileSync(target) ?? '')
      return {
        stat: vi.fn(async () => fsMock.statSync(target)),
        read: vi.fn(async (buffer: Buffer, offset: number, length: number, position: number) => {
          const bytesRead = Math.max(0, Math.min(length, bytes.byteLength - position))
          if (bytesRead > 0) bytes.copy(buffer, offset, position, position + bytesRead)
          return { bytesRead, buffer }
        }),
        close: vi.fn(async () => undefined)
      }
    }),
    access: vi.fn(async (target: string) => {
      if (!fsMock.existsSync(target)) {
        throw Object.assign(new Error(`ENOENT: no such file or directory, access '${target}'`), {
          code: 'ENOENT'
        })
      }
    })
  }
  return {
    default: {
      ...fsMock,
      constants: { O_RDONLY: 0, O_NOFOLLOW: 0, O_CREAT: 0, O_EXCL: 0, O_WRONLY: 0 },
      promises
    }
  }
})

vi.mock('path', () => ({
  default: {
    join: vi.fn((...args: string[]) => args.join('/')),
    dirname: vi.fn((p: string) => p.split('/').slice(0, -1).join('/')),
    basename: vi.fn((p: string) => p.split('/').pop() || ''),
    extname: vi.fn((p: string) => {
      const base = p.split('/').pop() || ''
      const idx = base.lastIndexOf('.')
      return idx >= 0 ? base.slice(idx) : ''
    }),
    resolve: vi.fn((...args: string[]) => {
      let resolved = ''
      for (const part of args.filter(Boolean)) {
        if (part.startsWith('/')) {
          resolved = part
          continue
        }
        resolved = resolved ? `${resolved.replace(/\/+$/, '')}/${part}` : `/${part}`
      }
      return resolved || '/'
    }),
    relative: vi.fn((from: string, to: string) => {
      if (to.startsWith(from)) {
        return to.substring(from.length + 1)
      }
      return '../' + to
    }),
    isAbsolute: vi.fn((p: string) => p.startsWith('/')),
    sep: '/'
  }
}))

vi.mock('gray-matter', () => {
  const parser = vi.fn()
  ;(parser as any).stringify = vi.fn((content: string, data: Record<string, unknown>) => {
    const frontmatter = Object.entries(data)
      .map(([key, value]) => `${key}: ${String(value)}`)
      .join('\n')
    return `---\n${frontmatter}\n---\n${content}`
  })
  return {
    default: parser
  }
})

vi.mock('node:child_process', () => ({
  execFile: vi.fn(
    (
      _file: string,
      _args: string[],
      _options: unknown,
      callback: (error: Error | null, stdout: string, stderr: string) => void
    ) => {
      callback(null, '', '')
    }
  )
}))

vi.mock('node:crypto', async () => ({
  ...(await vi.importActual<typeof import('node:crypto')>('node:crypto')),
  randomUUID: vi.fn().mockReturnValue('12345678-1234-1234-1234-123456789abc')
}))

vi.mock('@shared/logger', () => ({
  default: {
    error: vi.fn(),
    warn: vi.fn(),
    info: vi.fn(),
    verbose: vi.fn(),
    debug: vi.fn(),
    silly: vi.fn(),
    log: vi.fn()
  }
}))

vi.mock('../../../src/main/skill/discoveryWorker', () => discoveryWorkerMock)
vi.mock('../../../src/main/skill/archive', () => skillArchiveMock)

// Import mocked modules
import fs from 'fs'
import path from 'path'
import matter from 'gray-matter'
import { randomUUID } from 'node:crypto'
import logger from '@shared/logger'
import { SKILL_CONFIG, SkillService } from '../../../src/main/skill/index'
import type {
  IFileWatcherService,
  WatchBatchListener,
  WatcherEvent,
  WatcherStatus,
  WatchMode,
  WatchRequest,
  WatchStatusListener
} from '../../../src/main/platform/fileWatcher'

function createDirEntry(name: string) {
  return {
    name,
    isDirectory: () => true,
    isSymbolicLink: () => false
  }
}

function createFileEntry(name: string) {
  return {
    name,
    isDirectory: () => false,
    isSymbolicLink: () => false
  }
}

function mockSkillTree(relativeRoots: string[]) {
  const tree = new Map<
    string,
    Array<ReturnType<typeof createDirEntry> | ReturnType<typeof createFileEntry>>
  >()
  tree.set(DEFAULT_SKILLS_DIR, [])

  for (const relativeRoot of relativeRoots) {
    const segments = relativeRoot.split('/').filter(Boolean)
    let currentDir = DEFAULT_SKILLS_DIR

    segments.forEach((segment, index) => {
      const nextDir = `${currentDir}/${segment}`
      const currentEntries = tree.get(currentDir) ?? []
      if (!currentEntries.some((entry) => entry.name === segment)) {
        currentEntries.push(createDirEntry(segment))
        tree.set(currentDir, currentEntries)
      }

      if (!tree.has(nextDir)) {
        tree.set(nextDir, [])
      }

      if (index === segments.length - 1) {
        tree.get(nextDir)?.push(createFileEntry('SKILL.md'))
      }

      currentDir = nextDir
    })
  }

  ;(fs.readdirSync as Mock).mockImplementation((target: string) => {
    return tree.get(String(target).replace(/\/+$/, '')) ?? []
  })
}

function createSkillMetadata(name: string, dirName: string): SkillMetadata {
  return {
    name,
    description: `${name} description`,
    path: `${DEFAULT_SKILLS_DIR}/${dirName}/SKILL.md`,
    skillRoot: `${DEFAULT_SKILLS_DIR}/${dirName}`,
    category: null
  }
}

type FakeWatcher = {
  request: WatchRequest
  close: ReturnType<typeof vi.fn>
  emit(events: WatcherEvent[], mode?: WatchMode): Promise<void>
  emitStatus(status: Partial<WatcherStatus>): void
}

function createFakeWatcherService() {
  const watchers: FakeWatcher[] = []
  const service: IFileWatcherService = {
    watch: vi.fn(async (request, onBatch: WatchBatchListener, _onStatus?: WatchStatusListener) => {
      const watcher: FakeWatcher = {
        request,
        close: vi.fn().mockResolvedValue(undefined),
        async emit(events, mode = 'native') {
          const listener = onBatch as unknown as (batch: {
            watchId: string
            rootPath: string
            purpose: WatchRequest['purpose']
            hostKind: WatchRequest['hostKind']
            mode: WatchMode
            events: WatcherEvent[]
            version: number
          }) => unknown
          await listener({
            watchId: request.id,
            rootPath: request.rootPath,
            purpose: request.purpose,
            hostKind: request.hostKind,
            mode,
            events,
            version: Date.now()
          })
        },
        emitStatus(status) {
          _onStatus?.({
            watchId: request.id,
            rootPath: request.rootPath,
            purpose: request.purpose,
            hostKind: request.hostKind,
            health: 'degraded',
            mode: 'snapshot-polling',
            reason: 'native-error',
            version: Date.now(),
            ...status
          })
        }
      }
      watchers.push(watcher)
      return {
        close: watcher.close
      }
    }),
    destroy: vi.fn().mockResolvedValue(undefined)
  }

  return {
    service,
    watchers
  }
}

describe('SkillService', () => {
  let skillService: SkillService
  let mockProviderSettings: SkillSettingsPort
  let fakeWatcherService: ReturnType<typeof createFakeWatcherService>
  let configSettings: Map<string, unknown>

  const assignDiscoveredSkills = async (...names: string[]) => {
    const discoveredNames = (await skillService.getAllSkills()).map(({ name }) => name)
    await skillService.setSkillAssignments('deepchat', names.length > 0 ? names : discoveredNames)
  }

  beforeEach(() => {
    vi.clearAllMocks()
    ;(fs.renameSync as Mock).mockReset()
    ;(fs.copyFileSync as Mock).mockReset()
    ;(fs.rmSync as Mock).mockReset()
    ;(fs.existsSync as Mock).mockReset()
    ;(path.resolve as Mock).mockReset().mockImplementation((...args: string[]) => {
      let resolved = ''
      for (const part of args.filter(Boolean)) {
        if (part.startsWith('/')) {
          resolved = part
          continue
        }
        resolved = resolved ? `${resolved.replace(/\/+$/, '')}/${part}` : `/${part}`
      }
      return resolved || '/'
    })
    ;(path.relative as Mock).mockReset().mockImplementation((from: string, to: string) => {
      if (to.startsWith(from)) {
        return to.substring(from.length + 1)
      }
      return '../' + to
    })
    newSessionActiveSkillsStore.clear()
    configSettings = new Map()
    ;(randomUUID as Mock).mockReturnValue('12345678-1234-1234-1234-123456789abc')

    mockProviderSettings = {
      getPath: vi.fn().mockReturnValue(''),
      getManagementState: vi.fn(() => configSettings.get('skills.managementState') as never),
      setManagementState: vi.fn((value) => {
        configSettings.set('skills.managementState', value)
      })
    } as unknown as SkillSettingsPort
    fakeWatcherService = createFakeWatcherService()

    // Setup default mocks
    ;(fs.existsSync as Mock).mockReturnValue(true)
    ;(fs.mkdirSync as Mock).mockReturnValue(undefined)
    ;(fs.mkdtempSync as Mock).mockReturnValue('/mock/temp/deepchat-skill-123')
    ;(fs.readdirSync as Mock).mockReturnValue([])
    ;(fs.statSync as Mock).mockReturnValue({
      dev: 1,
      ino: 1,
      nlink: 1,
      isFile: () => true,
      size: 0,
      mtimeMs: 1,
      ctimeMs: 1
    })
    ;(fs.realpathSync as Mock).mockImplementation((target: string) => target)
    ;(fs.lstatSync as Mock).mockImplementation((target: string) => {
      const isFile = target.endsWith('/SKILL.md')
      return {
        dev: 1,
        ino: isFile ? 1 : 2,
        nlink: 1,
        size: 0,
        mtimeMs: 1,
        ctimeMs: 1,
        isDirectory: () => !isFile,
        isFile: () => isFile,
        isSymbolicLink: () => false
      }
    })
    ;(fs.promises.stat as Mock).mockImplementation(async (...args: unknown[]) =>
      (fs.statSync as Mock)(...args)
    )
    ;(fs.promises.readFile as Mock).mockImplementation(async (...args: unknown[]) => {
      const result = (fs.readFileSync as Mock)(...args)
      return result === undefined ? 'test' : result
    })
    ;(fs.promises.readdir as Mock).mockImplementation(async (...args: unknown[]) =>
      (fs.readdirSync as Mock)(...args)
    )
    ;(fs.promises.access as Mock).mockImplementation(async (target: string) => {
      if (!(fs.existsSync as Mock)(target)) {
        throw Object.assign(new Error(`ENOENT: no such file or directory, access '${target}'`), {
          code: 'ENOENT'
        })
      }
    })
    ;(matter as unknown as Mock).mockReturnValue({
      data: { name: 'test-skill', description: 'Test skill' },
      content: '# Test content'
    })
    discoveryWorkerMock.discoverSkillMetadataInWorker.mockRejectedValue(
      new Error('worker unavailable')
    )
    discoveryWorkerMock.logSkillDiscoveryWorkerWarnings.mockImplementation(() => {})
    skillArchiveMock.extractSkillArchive.mockResolvedValue(undefined)
    ;(skillSessionStatePort.hasNewSession as Mock).mockResolvedValue(false)
    ;(skillSessionStatePort.repairImportedLegacySessionSkills as Mock).mockImplementation(
      async (conversationId: string) => newSessionActiveSkillsStore.get(conversationId) ?? []
    )

    skillService = new SkillService(
      mockProviderSettings,
      skillSessionStatePort as any,
      fakeWatcherService.service,
      publishDeepchatEventMock
    )
    ;(skillService as any).skillsDir = DEFAULT_SKILLS_DIR
    ;(skillService as any).sidecarDir = `${DEFAULT_SKILLS_DIR}/.deepchat-meta`
  })

  afterEach(async () => {
    await skillService.destroy()
  })

  describe('constructor', () => {
    it('should repair stale POSIX default skills paths from another user profile', async () => {
      ;(mockProviderSettings.getPath as Mock).mockReturnValue('/Users/legacy-user/.deepchat/skills')
      ;(app.getPath as Mock).mockImplementation((name: string) => {
        if (name === 'home') return '/mock/home'
        if (name === 'temp') return '/mock/temp'
        return '/mock/' + name
      })

      const presenter = new SkillService(
        mockProviderSettings,
        skillSessionStatePort as any,
        fakeWatcherService.service,
        publishDeepchatEventMock
      )
      await expect(presenter.getSkillsDir()).resolves.toBe('/mock/home/.deepchat/skills')
      presenter.destroy()
    })

    it('should repair stale Windows default skills paths from another user profile', async () => {
      ;(mockProviderSettings.getPath as Mock).mockReturnValue(
        'C:\\Users\\legacy-user\\.deepchat\\skills\\nested'
      )
      ;(app.getPath as Mock).mockImplementation((name: string) => {
        if (name === 'home') return '/mock/home'
        if (name === 'temp') return '/mock/temp'
        return '/mock/' + name
      })

      const presenter = new SkillService(
        mockProviderSettings,
        skillSessionStatePort as any,
        fakeWatcherService.service,
        publishDeepchatEventMock
      )
      await expect(presenter.getSkillsDir()).resolves.toBe('/mock/home/.deepchat/skills/nested')
      presenter.destroy()
    })
  })

  describe('getSkillsDir', () => {
    it('should return the skills directory path', async () => {
      const dir = await skillService.getSkillsDir()
      expect(dir).toBeTruthy()
      expect(typeof dir).toBe('string')
    })
  })

  describe('initialize', () => {
    it('keeps migration authoritative and retries startup after a migration failure', async () => {
      const error = new Error('Symbolic links are not allowed in Skill snapshots')
      const installSpy = vi.spyOn(skillService, 'installBuiltinSkills').mockResolvedValue()
      const discoverSpy = vi.spyOn(skillService, 'discoverSkills').mockResolvedValue([])
      vi.spyOn(skillService as any, 'migrateSharedSkills')
        .mockRejectedValueOnce(error)
        .mockResolvedValue(undefined)

      await expect(skillService.initialize()).rejects.toBe(error)

      expect(installSpy).toHaveBeenCalledOnce()
      expect(discoverSpy).toHaveBeenCalledOnce()
      expect(fakeWatcherService.service.watch).not.toHaveBeenCalled()
      expect((skillService as any).initialized).toBe(false)
      expect(logger.warn).toHaveBeenCalledWith(
        '[SkillService] Shared Skills migration failed; startup can retry.',
        { error }
      )

      await expect(skillService.initialize()).resolves.toBeUndefined()
      expect(installSpy).toHaveBeenCalledTimes(2)
      expect(discoverSpy).toHaveBeenCalledTimes(2)
      expect(fakeWatcherService.service.watch).toHaveBeenCalledOnce()
      expect((skillService as any).initialized).toBe(true)
    })
  })

  describe('discoverSkills', () => {
    it('continues discovery when a sibling directory cannot be read', async () => {
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readdirSync as Mock).mockImplementation((target: string) => {
        if (target === DEFAULT_SKILLS_DIR) {
          return [createDirEntry('broken-skill'), createDirEntry('working-skill')]
        }
        if (target === `${DEFAULT_SKILLS_DIR}/broken-skill`) {
          throw new Error('Access denied')
        }
        if (target === `${DEFAULT_SKILLS_DIR}/working-skill`) {
          return [createFileEntry('SKILL.md')]
        }
        return []
      })
      ;(fs.readFileSync as Mock).mockImplementation((target: string) => target)
      ;(matter as unknown as Mock).mockImplementation((raw: string) => ({
        data: {
          name: raw.includes('working-skill') ? 'working-skill' : 'broken-skill',
          description: 'Skill description'
        },
        content: '# Skill body'
      }))

      const skills = await skillService.discoverSkills()

      expect(skills).toEqual([
        expect.objectContaining({
          name: 'working-skill'
        })
      ])
      expect(logger.warn).toHaveBeenCalledWith(
        '[SkillService] Failed to scan skill directory, skipping subtree',
        expect.objectContaining({
          currentDir: `${DEFAULT_SKILLS_DIR}/broken-skill`,
          error: expect.any(Error)
        })
      )
    })

    it('sorts manifest paths before resolving duplicate skill names', async () => {
      const firstPath = `${DEFAULT_SKILLS_DIR}/a-first/SKILL.md`
      const secondPath = `${DEFAULT_SKILLS_DIR}/z-second/SKILL.md`

      ;(skillService as any).collectSkillManifestPaths = vi
        .fn()
        .mockReturnValue([secondPath, firstPath])
      ;(skillService as any).parseSkillMetadata = vi
        .fn()
        .mockImplementation(async (skillPath: string) => ({
          name: 'duplicate-skill',
          description: 'Duplicate skill',
          path: skillPath,
          skillRoot: path.dirname(skillPath),
          category: null
        }))

      const skills = await skillService.discoverSkills()

      expect(
        (skillService as any).parseSkillMetadata.mock.calls.map((call: unknown[]) => call[0])
      ).toEqual([firstPath, secondPath])
      expect(skills).toEqual([
        expect.objectContaining({
          name: 'duplicate-skill',
          path: firstPath
        })
      ])
      expect(logger.warn).toHaveBeenCalledWith(
        '[SkillService] Duplicate skill name discovered. Keeping the first entry.',
        expect.objectContaining({
          name: 'duplicate-skill',
          path: secondPath
        })
      )
    })
  })

  describe('getMetadataList', () => {
    it('snapshots assigned Skills from an already-discovered detached catalog', async () => {
      expect(skillService.snapshotCachedMetadataList('deepchat', { maxItems: 10 })).toEqual({
        state: 'unavailable'
      })
      expect(discoveryWorkerMock.discoverSkillMetadataInWorker).not.toHaveBeenCalled()

      mockSkillTree(['test'])
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readFileSync as Mock).mockReturnValue('test')
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'test', description: 'Test' },
        content: ''
      })
      await skillService.getMetadataList()
      await assignDiscoveredSkills()

      const first = skillService.snapshotCachedMetadataList('deepchat', { maxItems: 10 })
      expect(first).toMatchObject({
        state: 'ready',
        skills: [expect.objectContaining({ name: 'test', description: 'Test' })]
      })
      if (first.state === 'ready') {
        ;(first.skills[0] as { description: string }).description = 'mutated snapshot'
      }
      expect(skillService.snapshotCachedMetadataList('deepchat', { maxItems: 10 })).toMatchObject({
        state: 'ready',
        skills: [expect.objectContaining({ name: 'test', description: 'Test' })]
      })

      ;(skillService as any).metadataCache.set('second', createSkillMetadata('second', 'second'))
      await assignDiscoveredSkills('test', 'second')
      expect(skillService.snapshotCachedMetadataList('deepchat', { maxItems: 1 })).toEqual({
        state: 'overflow',
        minimumItemCount: 2
      })
    })

    it('shows plugin-owned skills after registration and hides them after unregistering owner', async () => {
      mockSkillTree(['regular-skill'])
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readFileSync as Mock).mockImplementation((target: string) =>
        target.includes('plugin-skill') ? 'plugin-skill' : 'regular-skill'
      )
      ;(matter as unknown as Mock).mockImplementation((content: string) => {
        if (content === 'plugin-skill') {
          return {
            data: { name: 'plugin-skill', description: 'Plugin skill' },
            content:
              'Plugin root: `${PLUGIN_ROOT}`. Arch: `${PROCESS_ARCH}`. Owner: `${OWNER_PLUGIN_ID}`.'
          }
        }

        return {
          data: { name: 'regular-skill', description: 'Regular' },
          content: ''
        }
      })

      await skillService.registerPluginSkill({
        ownerPluginId: 'com.deepchat.plugins.fixture',
        id: 'plugin-skill',
        skillRoot: '/plugins/fixture/plugin-skill',
        pluginRoot: '/plugins/fixture'
      })
      await assignDiscoveredSkills('regular-skill', 'plugin-skill')

      expect((await skillService.getMetadataList()).map((skill) => skill.name)).toEqual([
        'regular-skill',
        'plugin-skill'
      ])
      const pluginSkillContent = await skillService.loadSkillContent('plugin-skill')
      expect(pluginSkillContent?.name).toBe('plugin-skill')
      expect(pluginSkillContent?.content).toContain('Skill root: `/plugins/fixture/plugin-skill`')
      expect(pluginSkillContent?.content).toContain('Plugin root: `/plugins/fixture`')
      expect(pluginSkillContent?.content).toContain(`Arch: \`${process.arch}\``)
      expect(pluginSkillContent?.content).toContain('Owner: `com.deepchat.plugins.fixture`')
      const statPluginPath = (target: string) => {
        const isFile = target.endsWith('/SKILL.md')
        const size = isFile
          ? Buffer.byteLength(String((fs.readFileSync as Mock)(target) ?? ''), 'utf8')
          : 0
        return {
          dev: 1,
          ino: isFile ? 1 : 2,
          nlink: 1,
          size,
          mtimeMs: 1,
          ctimeMs: 1,
          isDirectory: () => !isFile,
          isFile: () => isFile,
          isSymbolicLink: () => false
        }
      }
      ;(fs.statSync as Mock).mockImplementation(statPluginPath)
      ;(fs.lstatSync as Mock).mockImplementation(statPluginPath)
      expect(
        (await skillService.viewSkillForAgent('deepchat', 'plugin-skill')).contentIdentity?.sourceId
      ).toBe('/plugins/fixture/plugin-skill')

      ;(skillSessionStatePort.hasNewSession as Mock).mockResolvedValue(true)
      await skillService.setActiveSkills('plugin-conv', ['plugin-skill'])
      expect(await skillService.getActiveSkills('plugin-conv')).toEqual(['plugin-skill'])

      await skillService.unregisterPluginSkillsByOwner('com.deepchat.plugins.fixture')

      expect((await skillService.getMetadataList()).map((skill) => skill.name)).toEqual([
        'regular-skill'
      ])
      expect(await skillService.loadSkillContent('plugin-skill')).toBeNull()
      expect(await skillService.getActiveSkills('plugin-conv')).toEqual([])
    })
  })

  describe('skill management state', () => {
    it('keeps unused Skills globally while filtering the Agent catalog', async () => {
      mockSkillTree(['test-skill'])
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readFileSync as Mock).mockReturnValue('test')
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'test-skill', description: 'Test' },
        content: '# Test'
      })
      await skillService.discoverSkills()
      await assignDiscoveredSkills()
      publishDeepchatEventMock.mockClear()

      await skillService.setSkillDeepChatDisabled('test-skill', true)

      expect((await skillService.getMetadataList()).map((skill) => skill.name)).toEqual([])
      expect(await skillService.loadSkillContent('test-skill')).toEqual(
        expect.objectContaining({ name: 'test-skill' })
      )
      expect(await skillService.validateSkillNames(['test-skill'])).toEqual([])
      expect(await skillService.getUnifiedSkillCatalog()).toEqual([])
      expect(await skillService.getAllSkills()).toEqual([
        expect.objectContaining({
          name: 'test-skill',
          deepchatDisabled: true
        })
      ])
      expect(publishDeepchatEventMock).toHaveBeenCalledWith(
        'skills.catalog.changed',
        expect.objectContaining({
          reason: 'assignments-updated',
          name: 'test-skill',
          agentIds: ['deepchat']
        })
      )

      const rehydratedPresenter = new SkillService(
        mockProviderSettings,
        skillSessionStatePort as any,
        fakeWatcherService.service,
        publishDeepchatEventMock
      )
      ;(rehydratedPresenter as any).skillsDir = DEFAULT_SKILLS_DIR
      ;(rehydratedPresenter as any).sidecarDir = `${DEFAULT_SKILLS_DIR}/.deepchat-meta`
      await rehydratedPresenter.discoverSkills()

      expect((await rehydratedPresenter.getMetadataList()).map((skill) => skill.name)).toEqual([])
      await rehydratedPresenter.destroy()

      await skillService.setSkillDeepChatDisabled('test-skill', false)

      expect((await skillService.getMetadataList()).map((skill) => skill.name)).toEqual([
        'test-skill'
      ])
      expect(await skillService.validateSkillNames(['test-skill'])).toEqual(['test-skill'])
    })
  })

  describe('loadSkillContent', () => {
    beforeEach(() => {
      const manifestBytes = Buffer.from('test content')
      mockSkillTree(['test-skill'])
      ;(fs.existsSync as Mock).mockImplementation((target: string) => !target.includes('/scripts'))
      ;(fs.readFileSync as Mock).mockReturnValue(manifestBytes)
      ;(fs.statSync as Mock).mockReturnValue({
        dev: 1,
        ino: 1,
        nlink: 1,
        isFile: () => true,
        size: manifestBytes.byteLength,
        mtimeMs: 1,
        ctimeMs: 1
      })
      ;(fs.lstatSync as Mock).mockImplementation((target: string) => {
        const isFile = target.endsWith('/SKILL.md')
        return {
          dev: 1,
          ino: isFile ? 1 : 2,
          nlink: 1,
          size: isFile ? manifestBytes.byteLength : 0,
          mtimeMs: 1,
          ctimeMs: 1,
          isDirectory: () => !isFile,
          isFile: () => isFile,
          isSymbolicLink: () => false
        }
      })
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'test-skill', description: 'Test' },
        content: '# Skill content here'
      })
    })

    it('snapshots executable bytes and supporting files only for fresh materialization', async () => {
      const skillRoot = `${DEFAULT_SKILLS_DIR}/test-skill`
      const directories = new Set([
        DEFAULT_SKILLS_DIR,
        skillRoot,
        `${skillRoot}/scripts`,
        `${skillRoot}/scripts/templates`,
        `${skillRoot}/ooxml`,
        `${skillRoot}/ooxml/schemas`
      ])
      const contents = new Map([
        [`${skillRoot}/SKILL.md`, Buffer.from('---\nname: test-skill\n---\nUse the script')],
        [`${skillRoot}/scripts/run.js`, Buffer.from("require('./templates/config.json')")],
        [`${skillRoot}/scripts/templates/config.json`, Buffer.from('{"value":1}')],
        [`${skillRoot}/ooxml/schemas/document.xsd`, Buffer.from('<schema/>')]
      ])
      const entries = new Map<string, ReturnType<typeof createDirEntry>[] | any[]>([
        [DEFAULT_SKILLS_DIR, [createDirEntry('test-skill')]],
        [
          skillRoot,
          [createFileEntry('SKILL.md'), createDirEntry('scripts'), createDirEntry('ooxml')]
        ],
        [`${skillRoot}/scripts`, [createFileEntry('run.js'), createDirEntry('templates')]],
        [`${skillRoot}/scripts/templates`, [createFileEntry('config.json')]],
        [`${skillRoot}/ooxml`, [createDirEntry('schemas')]],
        [`${skillRoot}/ooxml/schemas`, [createFileEntry('document.xsd')]]
      ])
      const inode = (target: string) =>
        Array.from(target).reduce((total, char) => total + char.charCodeAt(0), 1)
      const stats = (target: string) => {
        const isDirectory = directories.has(target)
        const bytes = contents.get(target) ?? Buffer.alloc(0)
        return {
          dev: 1,
          ino: inode(target),
          nlink: 1,
          size: bytes.byteLength,
          mtimeMs: 1,
          isDirectory: () => isDirectory,
          isFile: () => !isDirectory && contents.has(target),
          isSymbolicLink: () => false
        }
      }
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readdirSync as Mock).mockImplementation((target: string) => entries.get(target) ?? [])
      ;(fs.lstatSync as Mock).mockImplementation(stats)
      ;(fs.statSync as Mock).mockImplementation(stats)
      ;(fs.readFileSync as Mock).mockImplementation((target: string) => contents.get(target))
      ;(matter as unknown as Mock).mockReturnValue({
        content: 'Use the script',
        data: {
          name: 'test-skill',
          description: 'Test',
          executionSupportPaths: ['ooxml']
        }
      })

      await skillService.discoverSkills()
      await assignDiscoveredSkills()
      await skillService.saveSkillExtension('test-skill', {
        version: 1,
        env: { API_TOKEN: 'must-not-enter-tape' },
        runtimePolicy: { python: 'auto', node: 'builtin' },
        scriptOverrides: {}
      })
      ;(fs.promises.opendir as Mock).mockClear()
      ;(fs.promises.readdir as Mock).mockClear()
      const [first] = await skillService.resolveFreshEffectiveSkillContents('deepchat', [
        'test-skill'
      ])

      expect(first.executionPackage.files.map(({ relativePath }) => relativePath)).toEqual([
        'ooxml/schemas/document.xsd',
        'scripts/run.js',
        'scripts/templates/config.json'
      ])
      expect(first.executionPackage.executables).toEqual([
        { relativePath: 'scripts/run.js', runtime: 'node', enabled: true }
      ])
      expect(first.executionPackage.runtimePolicy.node).toBe('builtin')
      expect(first.executionPackage.environmentBindingId).toBe(
        '12345678-1234-1234-1234-123456789abc'
      )
      expect(first.executionPackage).not.toHaveProperty('env')
      expect(JSON.stringify(first.executionPackage)).not.toContain('API_TOKEN')
      expect(first.executionPackage.files[1].base64).toBe(
        contents.get(`${skillRoot}/scripts/run.js`)!.toString('base64')
      )
      expect((fs.promises.opendir as Mock).mock.calls.map(([target]) => target)).toEqual(
        expect.arrayContaining([
          `${skillRoot}/scripts`,
          `${skillRoot}/scripts/templates`,
          `${skillRoot}/ooxml`,
          `${skillRoot}/ooxml/schemas`
        ])
      )
      expect(fs.promises.readdir).not.toHaveBeenCalledWith(
        `${skillRoot}/scripts`,
        expect.anything()
      )

      contents.set(`${skillRoot}/scripts/run.js`, Buffer.from("console.log('new version')"))
      const [second] = await skillService.resolveFreshEffectiveSkillContents('deepchat', [
        'test-skill'
      ])
      expect(second.executionPackage.files[1].sha256).not.toBe(
        first.executionPackage.files[1].sha256
      )

      ;(matter as unknown as Mock).mockReturnValue({
        content: 'Use the script',
        data: { name: 'test-skill', description: 'Test' }
      })
      const [withoutSupport] = await skillService.resolveFreshEffectiveSkillContents('deepchat', [
        'test-skill'
      ])
      expect(withoutSupport.executionPackage.files.map(({ relativePath }) => relativePath)).toEqual(
        ['scripts/run.js', 'scripts/templates/config.json']
      )

      ;(matter as unknown as Mock).mockReturnValue({
        content: 'Use the script',
        data: {
          name: 'test-skill',
          description: 'Test',
          executionSupportPaths: 'ooxml'
        }
      })
      await expect(
        skillService.resolveFreshEffectiveSkillContents('deepchat', ['test-skill'])
      ).rejects.toThrow('executionSupportPaths must be an array of strings')
    })

    it('fails closed when the catalog changes during a fresh resolve', async () => {
      await skillService.discoverSkills()
      await assignDiscoveredSkills()
      const lstat = fs.promises.lstat as Mock
      lstat.mockImplementationOnce(async (...args: Parameters<typeof fs.promises.lstat>) => {
        await skillService.discoverSkills('deepchat')
        return (fs.lstatSync as Mock)(...args)
      })

      await expect(
        skillService.resolveFreshEffectiveSkillContents('deepchat', ['test-skill'])
      ).rejects.toThrow('catalog changed while effective content was being resolved')
    })
  })

  describe('viewSkill', () => {
    beforeEach(async () => {
      mockSkillTree(['engineering/test-skill'])
      ;(fs.existsSync as Mock).mockImplementation((target: string) => {
        if (target.includes('/references') || target.includes('/scripts')) {
          return true
        }
        return true
      })
      ;(fs.readdirSync as Mock).mockImplementation((target: string) => {
        if (target === DEFAULT_SKILLS_DIR) {
          return [createDirEntry('engineering')]
        }
        if (target === `${DEFAULT_SKILLS_DIR}/engineering`) {
          return [createDirEntry('test-skill')]
        }
        if (target === `${DEFAULT_SKILLS_DIR}/engineering/test-skill`) {
          return [
            createFileEntry('SKILL.md'),
            createDirEntry('references'),
            createDirEntry('scripts')
          ]
        }
        if (target === `${DEFAULT_SKILLS_DIR}/engineering/test-skill/references`) {
          return [createFileEntry('guide.md')]
        }
        if (target === `${DEFAULT_SKILLS_DIR}/engineering/test-skill/scripts`) {
          return [createFileEntry('run.py')]
        }
        return []
      })
      ;(fs.readFileSync as Mock).mockImplementation((target: string) => {
        if (target.endsWith('/guide.md')) {
          return '# Guide'
        }
        if (target.endsWith('/run.py')) {
          return 'print("hi")'
        }
        return '---\nname: test-skill\ndescription: Test\nplatforms:\n  - macos\n---\n\n# Skill body'
      })
      const statForViewPath = (target: string) => {
        const isFile =
          target.endsWith('/SKILL.md') || target.endsWith('/guide.md') || target.endsWith('/run.py')
        const bytes = isFile
          ? Buffer.from((fs.readFileSync as Mock)(target) ?? '')
          : Buffer.alloc(0)
        return {
          dev: 1,
          ino: target.endsWith('/SKILL.md') ? 1 : target.endsWith('/run.py') ? 2 : 3,
          nlink: 1,
          size: bytes.byteLength,
          mtimeMs: 1,
          ctimeMs: 1,
          isDirectory: () => !isFile,
          isFile: () => isFile,
          isSymbolicLink: () => false
        }
      }
      ;(fs.statSync as Mock).mockImplementation(statForViewPath)
      ;(fs.lstatSync as Mock).mockImplementation(statForViewPath)
      ;(matter as unknown as Mock).mockReturnValue({
        data: {
          name: 'test-skill',
          description: 'Test',
          platforms: ['macos']
        },
        content: '# Skill body'
      })
      await skillService.discoverSkills()
      await assignDiscoveredSkills()
    })

    it('keeps a Skill view authorized by the current Run snapshot after unassignment', async () => {
      await skillService.setSkillAssignment('deepchat', 'test-skill', false)

      await expect(skillService.viewSkillForAgent('deepchat', 'test-skill')).resolves.toEqual({
        success: false,
        error: 'Skill "test-skill" not found'
      })

      const result = await skillService.viewSkillForAgent('deepchat', 'test-skill', {
        conversationId: 'conv-view',
        activeSkillNames: ['test-skill']
      })

      expect(result).toEqual(
        expect.objectContaining({
          success: true,
          name: 'test-skill',
          isPinned: false
        })
      )
    })

    it('rejects oversized skill markdown files before loading content', async () => {
      ;(fs.statSync as Mock).mockReturnValue({
        isFile: () => true,
        size: 6 * 1024 * 1024,
        mtimeMs: Date.now()
      })
      ;(fs.readFileSync as Mock).mockClear()

      const result = await skillService.viewSkill('test-skill')

      expect(result).toEqual({
        success: false,
        error: '[SkillService] Skill file too large: 6291456 bytes (max: 5242880)'
      })
      expect(fs.readFileSync).not.toHaveBeenCalledWith(
        expect.stringContaining('/test-skill/SKILL.md'),
        'utf-8'
      )
    })
  })

  describe('manageDraftSkill', () => {
    it('rejects draft file writes outside allowed folders', async () => {
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'draft-skill', description: 'Draft' },
        content: '# Draft body'
      })

      const draft = await skillService.manageDraftSkill('conv-draft', {
        action: 'create',
        content: '---\nname: draft-skill\ndescription: Draft\n---\n\n# Draft body'
      })

      const result = await skillService.manageDraftSkill('conv-draft', {
        action: 'write_file',
        draftId: draft.draftId,
        filePath: 'notes/guide.md',
        fileContent: '# Guide'
      })

      expect(result).toEqual({
        success: false,
        action: 'write_file',
        error: 'Draft file path must stay within allowed draft folders'
      })
    })

    it('installs draft content and removes the temp draft', async () => {
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'draft-skill', description: 'Draft' },
        content: '# Draft body'
      })
      const draftId = 'draft-12345678-1234-1234-1234-123456789abc'
      const draftPath = (skillService as any).getDraftPathForId('conv-draft', draftId)
      expect(draftPath).toBeTruthy()
      ;(fs.existsSync as Mock).mockImplementation((target: string) => {
        if (target === `${DEFAULT_SKILLS_DIR}/draft-skill`) return false
        if (target.includes('/.install-draft-skill-')) return target.endsWith('/SKILL.md')
        return (
          target === draftPath ||
          target === `${draftPath}/SKILL.md` ||
          target === '/mock/temp/deepchat-skill-drafts' ||
          target === `${DEFAULT_SKILLS_DIR}`
        )
      })
      ;(fs.readFileSync as Mock).mockImplementation((target: string) => {
        if (target === `${draftPath}/SKILL.md`) {
          return '---\nname: draft-skill\ndescription: Draft\n---\n\n# Draft body'
        }
        return 'test'
      })
      ;(fs.readdirSync as Mock).mockImplementation((target: string) => {
        if (target === draftPath) return [createFileEntry('SKILL.md')]
        return []
      })

      const result = await skillService.installDraftSkill('conv-draft', draftId)

      expect(result).toEqual({
        success: true,
        action: 'install',
        draftId,
        skillName: 'draft-skill',
        installedSkillName: 'draft-skill'
      })
      expect(fs.copyFileSync).toHaveBeenCalledWith(
        `${draftPath}/SKILL.md`,
        expect.stringContaining('/.install-draft-skill-')
      )
      expect(fs.rmSync).toHaveBeenCalledWith(draftPath, { recursive: true, force: true })
    })
  })

  describe('cleanupExpiredDrafts', () => {
    it('uses the last activity marker instead of the draft directory mtime', () => {
      const now = 1_000_000
      const conversationDir = '/mock/temp/deepchat-skill-drafts/conv-clean'
      const staleDraftDir = `${conversationDir}/draft-stale`
      const freshDraftDir = `${conversationDir}/draft-fresh`
      const staleMarker = `${staleDraftDir}/.lastActivity`
      const freshMarker = `${freshDraftDir}/.lastActivity`
      ;(skillService as any).draftsRoot = '/mock/temp/deepchat-skill-drafts'
      ;(fs.existsSync as Mock).mockImplementation((target: string) => {
        return (
          target === '/mock/temp/deepchat-skill-drafts' ||
          target === conversationDir ||
          target === staleMarker ||
          target === freshMarker
        )
      })
      ;(fs.readdirSync as Mock).mockImplementation((target: string) => {
        if (target === '/mock/temp/deepchat-skill-drafts') {
          return [createDirEntry('conv-clean')]
        }
        if (target === conversationDir) {
          return [createDirEntry('draft-stale'), createDirEntry('draft-fresh')]
        }
        return []
      })
      ;(fs.statSync as Mock).mockImplementation((target: string) => {
        if (target === staleMarker) {
          return { isFile: () => true, size: 0, mtimeMs: now - SKILL_CONFIG.DRAFT_RETENTION_MS - 1 }
        }
        if (target === freshMarker) {
          return { isFile: () => true, size: 0, mtimeMs: now - SKILL_CONFIG.DRAFT_RETENTION_MS + 1 }
        }
        if (target === staleDraftDir) {
          return { isFile: () => false, size: 0, mtimeMs: now }
        }
        if (target === freshDraftDir) {
          return {
            isFile: () => false,
            size: 0,
            mtimeMs: now - SKILL_CONFIG.DRAFT_RETENTION_MS - 1
          }
        }
        return { isFile: () => true, size: 0, mtimeMs: now }
      })

      const dateNowSpy = vi.spyOn(Date, 'now').mockReturnValue(now)

      ;(skillService as any).cleanupExpiredDrafts()

      expect(fs.rmSync).toHaveBeenCalledWith(staleDraftDir, { recursive: true, force: true })
      expect(fs.rmSync).not.toHaveBeenCalledWith(freshDraftDir, {
        recursive: true,
        force: true
      })

      dateNowSpy.mockRestore()
    })
  })

  describe('installFromFolder', () => {
    it('should return target_locked when overwrite backup rename is denied', async () => {
      const targetDir = `${DEFAULT_SKILLS_DIR}/locked-skill`
      const lockError = Object.assign(new Error('EPERM: operation not permitted, rename'), {
        code: 'EPERM'
      })
      ;(fs.existsSync as Mock).mockImplementation((target: string) => {
        if (target === '/source/locked' || target === '/source/locked/SKILL.md') return true
        if (target === targetDir || target === `${targetDir}/SKILL.md`) return true
        if (target.includes('/.install-locked-skill-')) return target.endsWith('/SKILL.md')
        return false
      })
      ;(fs.readFileSync as Mock).mockReturnValue('test')
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'locked-skill', description: 'Locked skill' },
        content: '# Content'
      })
      ;(fs.renameSync as Mock).mockImplementation(() => {
        throw lockError
      })

      const result = await skillService.installFromFolder('/source/locked', { overwrite: true })

      expect(result).toMatchObject({
        success: false,
        errorCode: 'target_locked',
        skillName: 'locked-skill',
        targetPath: targetDir
      })
      expect(fs.rmSync).not.toHaveBeenCalledWith(targetDir, { recursive: true, force: true })
    })
  })

  describe('Git install and sync directory', () => {
    beforeEach(() => {
      ;(path.resolve as Mock).mockImplementation((...args: string[]) => {
        let resolved = ''
        for (const part of args.filter(Boolean)) {
          if (part.startsWith('/')) {
            resolved = part
          } else {
            resolved = resolved ? `${resolved}/${part}` : `/${part}`
          }
        }
        return resolved || '/'
      })
      ;(path.relative as Mock).mockImplementation((from: string, to: string) => {
        if (to.startsWith(from)) return to.substring(from.length + 1)
        return '../' + to
      })
      ;(fs.readFileSync as Mock).mockReturnValue(
        '---\nname: guizang-ppt-skill\ndescription: PPT\n---\n# PPT'
      )
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'guizang-ppt-skill', description: 'Create PPT files' },
        content: '# PPT'
      })
    })

    it('installs a conflicting Git skill with the rename strategy and records provenance', async () => {
      ;(matter as unknown as Mock).mockImplementation(() => ({
        data: {
          name:
            (matter as unknown as { stringify: Mock }).stringify.mock.calls.length > 0
              ? 'guizang-ppt-skill-1'
              : 'guizang-ppt-skill',
          description: 'Create PPT files'
        },
        content: '# PPT'
      }))
      ;(fs.existsSync as Mock).mockImplementation((target: string) => {
        if (target.endsWith('/SKILL.md')) return true
        if (target === `${DEFAULT_SKILLS_DIR}/guizang-ppt-skill`) return true
        if (target === `${DEFAULT_SKILLS_DIR}/guizang-ppt-skill-1`) return false
        return true
      })
      ;(fs.readdirSync as Mock).mockReturnValue([createFileEntry('SKILL.md')])

      const results = await skillService.installSkillsFromGit({
        repoUrl: 'https://github.com/op7418/guizang-ppt-skill',
        skillNames: ['guizang-ppt-skill'],
        strategy: 'rename'
      })

      expect(results).toEqual([
        expect.objectContaining({
          success: true,
          sourceSkillName: 'guizang-ppt-skill',
          skillName: 'guizang-ppt-skill-1',
          targetPath: `${DEFAULT_SKILLS_DIR}/guizang-ppt-skill-1`
        })
      ])
      expect(fs.copyFileSync).toHaveBeenCalledWith(
        expect.stringContaining('/SKILL.md'),
        expect.stringContaining('/.install-guizang-ppt-skill-1-')
      )
      expect((matter as any).stringify).toHaveBeenCalledWith(
        '# PPT',
        expect.objectContaining({ name: 'guizang-ppt-skill-1' }),
        expect.any(Object)
      )
      expect(configSettings.get('skills.managementState')).toMatchObject({
        skills: {
          'guizang-ppt-skill-1': {
            source: {
              type: 'git-install',
              repoUrl: 'https://github.com/op7418/guizang-ppt-skill',
              repoFormat: 'single-skill'
            }
          }
        }
      })
      expect(publishDeepchatEventMock).toHaveBeenCalledWith('skills.catalog.changed', {
        reason: 'git-installed',
        agentIds: undefined,
        version: expect.any(Number)
      })
      expect(
        publishDeepchatEventMock.mock.calls.filter(
          ([eventName, payload]) =>
            eventName === 'skills.catalog.changed' && payload.reason === 'git-installed'
        )
      ).toHaveLength(1)
    })

    it('scans multi-skill Git repositories under skills/<name>/SKILL.md', async () => {
      ;(fs.existsSync as Mock).mockImplementation((target: string) => {
        if (target.endsWith('/SKILL.md') && target.includes('/skills/')) return true
        if (target.endsWith('/SKILL.md')) return false
        if (target.endsWith('/skills')) return true
        if (target === `${DEFAULT_SKILLS_DIR}/deck-a`) return false
        if (target === `${DEFAULT_SKILLS_DIR}/deck-b`) return false
        return true
      })
      ;(fs.readdirSync as Mock).mockImplementation((target: string) => {
        if (target.endsWith('/skills')) {
          return [createDirEntry('deck-a'), createDirEntry('deck-b')]
        }
        return []
      })
      ;(fs.readFileSync as Mock).mockImplementation((target: string) => target)
      ;(matter as unknown as Mock).mockImplementation((raw: string) => {
        const name = raw.includes('deck-b') ? 'deck-b' : 'deck-a'
        return {
          data: { name, description: `${name} description` },
          content: '# Skill'
        }
      })

      const result = await skillService.scanGitSkillRepo('/repos/multi-skills')

      expect(result).toEqual({
        repoUrl: '/repos/multi-skills',
        repoFormat: 'multi-skill',
        skills: [
          {
            name: 'deck-a',
            description: 'deck-a description',
            relativePath: 'skills/deck-a/SKILL.md',
            conflict: false,
            valid: true
          },
          {
            name: 'deck-b',
            description: 'deck-b description',
            relativePath: 'skills/deck-b/SKILL.md',
            conflict: false,
            valid: true
          }
        ]
      })
    })

    it('exports and imports the configured multi-skill sync directory layout', async () => {
      const syncDir = '/mock/sync'
      await skillService.setSkillsSyncDirectory({ skillsDirectory: syncDir })
      vi.spyOn(skillService, 'getAllSkills').mockResolvedValue([
        {
          name: 'guizang-ppt-skill',
          description: 'Create PPT files',
          path: `${DEFAULT_SKILLS_DIR}/guizang-ppt-skill/SKILL.md`,
          skillRoot: `${DEFAULT_SKILLS_DIR}/guizang-ppt-skill`,
          canonicalPath: `${DEFAULT_SKILLS_DIR}/guizang-ppt-skill`,
          sourceType: 'created',
          deepchatDisabled: false,
          agentLinks: {},
          mutable: true
        }
      ])
      ;(fs.existsSync as Mock).mockImplementation((target: string) => {
        if (target === `${syncDir}/skills/guizang-ppt-skill`) return false
        if (target === `${syncDir}/README.md`) return false
        if (target.endsWith('/SKILL.md')) return true
        if (target === `${DEFAULT_SKILLS_DIR}/guizang-ppt-skill`) return true
        return true
      })
      ;(fs.readdirSync as Mock).mockImplementation((target: string) => {
        if (target === `${DEFAULT_SKILLS_DIR}/guizang-ppt-skill`)
          return [createFileEntry('SKILL.md')]
        if (target === `${syncDir}/skills`) return [createDirEntry('guizang-ppt-skill')]
        if (target === `${syncDir}/skills/guizang-ppt-skill`) return [createFileEntry('SKILL.md')]
        return []
      })

      const exportResult = await skillService.executeSyncDirectoryExport({
        skillNames: ['guizang-ppt-skill']
      })
      const importPreview = await skillService.previewSyncDirectoryImport()
      const exportStagingPath =
        `${syncDir}/skills/.export-guizang-ppt-skill-` + '12345678-1234-1234-1234-123456789abc'

      expect(exportResult).toMatchObject({ success: true, exported: 1 })
      expect(fs.copyFileSync).toHaveBeenCalledWith(
        `${DEFAULT_SKILLS_DIR}/guizang-ppt-skill/SKILL.md`,
        `${exportStagingPath}/SKILL.md`
      )
      expect(fs.renameSync).toHaveBeenCalledWith(
        exportStagingPath,
        `${syncDir}/skills/guizang-ppt-skill`
      )
      expect(fs.writeFileSync).toHaveBeenCalledWith(
        `${syncDir}/README.md`,
        expect.stringContaining('DeepChat Skills'),
        'utf-8'
      )
      expect(importPreview.items).toEqual([
        expect.objectContaining({
          name: 'guizang-ppt-skill',
          state: 'same',
          sourcePath: `${syncDir}/skills/guizang-ppt-skill`
        })
      ])
    })

    it('restores the previous sync export when the staged commit fails', async () => {
      const syncDir = '/mock/sync'
      const sourcePath = `${DEFAULT_SKILLS_DIR}/atomic-skill`
      const targetPath = `${syncDir}/skills/atomic-skill`
      const stagingPath =
        `${syncDir}/skills/.export-atomic-skill-` + '12345678-1234-1234-1234-123456789abc'
      const backupPath =
        `${syncDir}/skills/.export-backup-atomic-skill-` + '12345678-1234-1234-1234-123456789abc'
      await skillService.setSkillsSyncDirectory({ skillsDirectory: syncDir })
      vi.spyOn(skillService, 'getAllSkills').mockResolvedValue([
        {
          agentId: 'deepchat',
          name: 'atomic-skill',
          description: 'Atomic export',
          path: `${sourcePath}/SKILL.md`,
          skillRoot: sourcePath,
          canonicalPath: sourcePath,
          sourceType: 'created',
          disabled: false,
          deepchatDisabled: false,
          agentLinks: {},
          mutable: true
        }
      ])
      ;(fs.existsSync as Mock).mockImplementation((target: string) => {
        if (target === `${sourcePath}/SKILL.md`) return true
        if (target === targetPath || target === stagingPath) return true
        return false
      })
      ;(fs.readdirSync as Mock).mockImplementation((target: string) =>
        target === sourcePath ? [createFileEntry('SKILL.md')] : []
      )
      ;(fs.renameSync as Mock).mockImplementation((source: string, target: string) => {
        if (source === stagingPath && target === targetPath) {
          throw new Error('commit failed')
        }
      })

      const result = await skillService.executeSyncDirectoryExport({
        skillNames: ['atomic-skill']
      })

      expect(result).toMatchObject({
        success: false,
        exported: 0,
        failed: [{ skillName: 'atomic-skill', reason: 'commit failed' }]
      })
      expect(fs.renameSync).toHaveBeenNthCalledWith(1, targetPath, backupPath)
      expect(fs.renameSync).toHaveBeenNthCalledWith(2, stagingPath, targetPath)
      expect(fs.renameSync).toHaveBeenNthCalledWith(3, backupPath, targetPath)
      expect(fs.rmSync).not.toHaveBeenCalledWith(targetPath, {
        recursive: true,
        force: true
      })
    })
  })

  describe('installFromZip', () => {
    it('should fail if SKILL.md not found in zip', async () => {
      // Reset path mock to default behavior
      ;(path.resolve as Mock).mockImplementation((...args: string[]) => {
        const last = args[args.length - 1]
        if (last && last.startsWith('/')) return last
        return '/' + args.filter(Boolean).join('/')
      })
      ;(fs.existsSync as Mock).mockImplementation((p: string) => {
        // Zip file exists
        if (p === '/path/to/skill.zip') return true
        // SKILL.md doesn't exist in extracted dir
        if (p.endsWith('SKILL.md')) return false
        // Temp dir exists
        return true
      })
      ;(fs.readdirSync as Mock).mockReturnValue([])

      const result = await skillService.installFromZip('/path/to/skill.zip')

      expect(result.success).toBe(false)
      expect(result.error).toContain('SKILL.md not found')
      expect(skillArchiveMock.extractSkillArchive).toHaveBeenCalledWith(
        '/path/to/skill.zip',
        '/mock/temp/deepchat-skill-123',
        { maxArchiveBytes: SKILL_CONFIG.ZIP_MAX_SIZE }
      )
    })
  })

  describe('updateSkillFile', () => {
    beforeEach(async () => {
      mockSkillTree(['test-skill'])
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readFileSync as Mock).mockReturnValue('test')
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'test-skill', description: 'Test' },
        content: ''
      })
      await skillService.discoverSkills()
      await assignDiscoveredSkills()
    })

    it('rolls back an updated manifest that no longer parses as the same Skill', async () => {
      const contentCache = (skillService as any).getContentCacheForAgent('deepchat') as Map<
        string,
        { name: string; content: string }
      >
      contentCache.set('test-skill', {
        name: 'test-skill',
        content: 'cached old content'
      })
      ;(skillService as any).parseSkillMetadata = vi.fn().mockResolvedValue(null)
      publishDeepchatEventMock.mockClear()

      const result = await skillService.updateSkillFile('test-skill', 'invalid content')

      expect(result).toMatchObject({
        success: false,
        error: expect.stringContaining('failed validation')
      })
      expect(fs.writeFileSync).toHaveBeenLastCalledWith(
        expect.stringContaining('/test-skill/SKILL.md'),
        'test',
        'utf-8'
      )
      expect(contentCache.get('test-skill')).toEqual({
        name: 'test-skill',
        content: 'cached old content'
      })
      expect(publishDeepchatEventMock).not.toHaveBeenCalled()
    })
  })

  describe('saveSkillWithExtension', () => {
    beforeEach(async () => {
      mockSkillTree(['test-skill'])
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readFileSync as Mock).mockImplementation((target: string) => {
        if (target.endsWith('/test-skill/SKILL.md')) {
          return 'old skill content'
        }
        return 'test'
      })
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'test-skill', description: 'Test' },
        content: ''
      })
      await skillService.discoverSkills()
      await assignDiscoveredSkills()
    })

    it('does not persist extension state when the updated manifest is invalid', async () => {
      const extension = {
        version: 1 as const,
        env: { API_KEY: 'secret' },
        runtimePolicy: { python: 'builtin' as const, node: 'system' as const },
        scriptOverrides: {}
      }
      const contentCache = (skillService as any).getContentCacheForAgent('deepchat') as Map<
        string,
        { name: string; content: string }
      >
      contentCache.set('test-skill', {
        name: 'test-skill',
        content: 'cached old content'
      })
      ;(skillService as any).parseSkillMetadata = vi.fn().mockResolvedValue(null)
      publishDeepchatEventMock.mockClear()

      const result = await skillService.saveSkillWithExtension(
        'test-skill',
        'invalid content',
        extension
      )

      expect(result).toMatchObject({
        success: false,
        error: expect.stringContaining('failed validation')
      })
      expect(fs.writeFileSync).toHaveBeenLastCalledWith(
        expect.stringContaining('/test-skill/SKILL.md'),
        'old skill content',
        'utf-8'
      )
      expect(
        (configSettings.get('skills.managementState') as any).agents.deepchat.bindings['test-skill']
          .extension
      ).toEqual({
        version: 1,
        env: {},
        runtimePolicy: { python: 'auto', node: 'auto' },
        scriptOverrides: {}
      })
      expect(contentCache.get('test-skill')).toEqual({
        name: 'test-skill',
        content: 'cached old content'
      })
      expect(publishDeepchatEventMock).not.toHaveBeenCalled()
    })
  })

  describe('getSkillFolderTree', () => {
    beforeEach(async () => {
      mockSkillTree(['test-skill'])
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readFileSync as Mock).mockReturnValue('test')
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'test-skill', description: 'Test' },
        content: ''
      })
      await skillService.discoverSkills()
      await assignDiscoveredSkills()
    })

    it('should return folder tree for existing skill', async () => {
      const tree = await skillService.getSkillFolderTree('test-skill')

      expect(tree).toEqual([
        {
          name: 'SKILL.md',
          type: 'file',
          path: `${DEFAULT_SKILLS_DIR}/test-skill/SKILL.md`
        }
      ])
    })
  })

  describe('skill runtime extensions', () => {
    beforeEach(async () => {
      mockSkillTree(['test-skill'])
      ;(fs.existsSync as Mock).mockImplementation((target: string) => !target.includes('/scripts'))
      ;(fs.readFileSync as Mock).mockReturnValue('test')
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'test-skill', description: 'Test' },
        content: ''
      })
      await skillService.discoverSkills()
      await assignDiscoveredSkills()
    })

    it('versions only environment changes in the opaque runtime binding', async () => {
      ;(randomUUID as Mock)
        .mockReturnValueOnce('11111111-1111-4111-8111-111111111111')
        .mockReturnValueOnce('22222222-2222-4222-8222-222222222222')
      const original = {
        version: 1 as const,
        env: { B: 'two', A: 'one' },
        runtimePolicy: { python: 'builtin' as const, node: 'system' as const },
        scriptOverrides: {}
      }
      await skillService.saveSkillExtension('test-skill', original)
      const firstBinding = (configSettings.get('skills.managementState') as any).agents.deepchat
        .bindings['test-skill'].runtimeBindingId

      await skillService.saveSkillExtension('test-skill', {
        ...original,
        env: { A: 'one', B: 'two' },
        runtimePolicy: { python: 'system', node: 'builtin' },
        scriptOverrides: { 'scripts/run.py': { enabled: false } }
      })
      const policyOnlyBinding = (configSettings.get('skills.managementState') as any).agents
        .deepchat.bindings['test-skill'].runtimeBindingId

      await skillService.saveSkillWithExtension('test-skill', 'new content', {
        ...original,
        env: { A: 'one', B: 'two' }
      })
      const contentOnlyBinding = (configSettings.get('skills.managementState') as any).agents
        .deepchat.bindings['test-skill'].runtimeBindingId

      await skillService.saveSkillExtension('test-skill', {
        ...original,
        env: { A: 'changed', B: 'two' }
      })
      const changedBinding = (configSettings.get('skills.managementState') as any).agents.deepchat
        .bindings['test-skill'].runtimeBindingId

      expect(firstBinding).toBe('11111111-1111-4111-8111-111111111111')
      expect(policyOnlyBinding).toBe(firstBinding)
      expect(contentOnlyBinding).toBe(firstBinding)
      expect(changedBinding).toBe('22222222-2222-4222-8222-222222222222')
      await expect(
        skillService.resolveSkillRuntimeEnvironmentBinding('deepchat', 'test-skill', firstBinding)
      ).rejects.toThrow(/binding changed/)
      await expect(
        skillService.resolveSkillRuntimeEnvironmentBinding('deepchat', 'test-skill', changedBinding)
      ).resolves.toEqual({ A: 'changed', B: 'two' })

      delete (configSettings.get('skills.managementState') as any).agents.deepchat.bindings[
        'test-skill'
      ].runtimeBindingId
      await expect(
        skillService.resolveSkillRuntimeEnvironmentBinding('deepchat', 'test-skill', null)
      ).rejects.toThrow(/missing an execution binding/)

      await skillService.saveSkillExtension('test-skill', { ...original, env: {} })
      expect(
        (configSettings.get('skills.managementState') as any).agents.deepchat.bindings['test-skill']
          .runtimeBindingId
      ).toBeUndefined()
      await expect(
        skillService.resolveSkillRuntimeEnvironmentBinding('deepchat', 'test-skill', null)
      ).resolves.toEqual({})
    })

    it('migrates legacy sidecar runtime config into database state', async () => {
      const extension = {
        version: 1 as const,
        env: { API_KEY: 'legacy-secret' },
        runtimePolicy: { python: 'builtin' as const, node: 'system' as const },
        scriptOverrides: {}
      }
      const sidecarPath = `${DEFAULT_SKILLS_DIR}/.deepchat-meta/test-skill.json`
      ;(fs.existsSync as Mock).mockImplementation((target: string) => {
        if (target === sidecarPath) return true
        return !target.includes('/scripts')
      })
      ;(fs.readFileSync as Mock).mockImplementation((target: string) => {
        if (target === sidecarPath) return JSON.stringify(extension)
        return 'test'
      })
      delete (configSettings.get('skills.managementState') as any).agents.deepchat.bindings[
        'test-skill'
      ]

      const loaded = await skillService.getSkillExtension('test-skill')

      expect(loaded).toEqual(extension)
      expect(
        (configSettings.get('skills.managementState') as any).agents.deepchat.bindings['test-skill']
          .extension
      ).toEqual(extension)
      const bindingId = (configSettings.get('skills.managementState') as any).agents.deepchat
        .bindings['test-skill'].runtimeBindingId
      expect(bindingId).toBe('12345678-1234-1234-1234-123456789abc')
      expect(await skillService.getSkillExtension('test-skill')).toEqual(extension)
      expect(
        (configSettings.get('skills.managementState') as any).agents.deepchat.bindings['test-skill']
          .runtimeBindingId
      ).toBe(bindingId)
      expect(fs.rmSync).toHaveBeenCalledWith(sidecarPath, { force: true })
    })
  })

  describe('snapshotPersistedActiveSkillNames', () => {
    it('clones persisted names without validating, repairing, or writing session state', () => {
      const persisted = ['skill-1', 'removed']
      newSessionActiveSkillsStore.set('snapshot-session', persisted)

      const snapshot = skillService.snapshotPersistedActiveSkillNames('snapshot-session')

      expect(snapshot).toEqual(persisted)
      expect(snapshot).not.toBe(persisted)
      expect(skillSessionStatePort.hasNewSession).not.toHaveBeenCalled()
      expect(skillSessionStatePort.repairImportedLegacySessionSkills).not.toHaveBeenCalled()
      expect(skillSessionStatePort.setPersistedNewSessionSkills).not.toHaveBeenCalled()
    })
  })

  describe('getActiveSkills', () => {
    it('migrates the old CUA active skill name to computer-use', async () => {
      ;(skillSessionStatePort.hasNewSession as Mock).mockResolvedValue(true)
      newSessionActiveSkillsStore.set('new-session-cua', ['cua-driver'])
      mockSkillTree(['computer-use'])
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readFileSync as Mock).mockReturnValue('test')
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'computer-use', description: 'Computer Use' },
        content: ''
      })
      await skillService.discoverSkills()
      await assignDiscoveredSkills()

      const active = await skillService.getActiveSkills('new-session-cua')

      expect(active).toEqual(['computer-use'])
      expect(skillSessionStatePort.setPersistedNewSessionSkills).toHaveBeenCalledWith(
        'new-session-cua',
        ['computer-use']
      )
    })

    it('returns empty array for retired raw legacy conversations', async () => {
      const active = await skillService.getActiveSkills('conv-123')

      expect(active).toEqual([])
      expect(skillSessionStatePort.repairImportedLegacySessionSkills).not.toHaveBeenCalled()
    })
  })

  describe('setActiveSkills', () => {
    beforeEach(async () => {
      mockSkillTree(['skill-1', 'skill-2'])
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readFileSync as Mock).mockReturnValue('test')
      let callIndex = 0
      ;(matter as unknown as Mock).mockImplementation(() => {
        callIndex++
        return {
          data: {
            name: callIndex === 1 ? 'skill-1' : 'skill-2',
            description: `Test ${callIndex}`
          },
          content: ''
        }
      })
      await skillService.discoverSkills()
      await assignDiscoveredSkills()
    })

    it('serializes an atomic removal with concurrent Session replacements', async () => {
      ;(skillSessionStatePort.hasNewSession as Mock).mockResolvedValue(true)
      newSessionActiveSkillsStore.set('new-session-concurrent', ['skill-1'])

      const replace = skillService.setActiveSkills('new-session-concurrent', ['skill-1', 'skill-2'])
      const remove = skillService.removeActiveSkill('new-session-concurrent', 'skill-1')

      await expect(Promise.all([replace, remove])).resolves.toEqual([
        ['skill-1', 'skill-2'],
        ['skill-2']
      ])
      await expect(skillService.getActiveSkills('new-session-concurrent')).resolves.toEqual([
        'skill-2'
      ])
    })
  })

  describe('clearNewAgentSessionSkills', () => {
    it('prevents in-flight Session Skill validation from restoring deleted state', async () => {
      ;(skillSessionStatePort.hasNewSession as Mock).mockResolvedValue(true)
      mockSkillTree(['skill-1'])
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readFileSync as Mock).mockReturnValue('test')
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'skill-1', description: 'Test' },
        content: ''
      })
      await skillService.discoverSkills()
      let releaseValidation!: () => void
      let markValidationStarted!: () => void
      const validationStarted = new Promise<void>((resolve) => {
        markValidationStarted = resolve
      })
      const originalValidate = skillService.validateSkillNames.bind(skillService)
      vi.spyOn(skillService, 'validateSkillNames').mockImplementation(async (...args: never[]) => {
        markValidationStarted()
        await new Promise<void>((resolve) => {
          releaseValidation = resolve
        })
        return await (originalValidate as (...values: never[]) => Promise<string[]>)(...args)
      })

      const set = skillService.setActiveSkills('new-session-deleting', ['skill-1'])
      await validationStarted
      const clear = skillService.clearNewAgentSessionSkills('new-session-deleting')
      releaseValidation()

      await expect(set).resolves.toEqual([])
      await expect(clear).resolves.toBeUndefined()
      await expect(skillService.getActiveSkills('new-session-deleting')).resolves.toEqual([])
      expect(newSessionActiveSkillsStore.get('new-session-deleting')).toEqual([])
      expect(publishDeepchatEventMock).not.toHaveBeenCalledWith(
        'skills.session.changed',
        expect.objectContaining({ conversationId: 'new-session-deleting', change: 'activated' })
      )
    })

    it('accepts writes for a reused Session identity after deletion finalization', async () => {
      ;(skillSessionStatePort.hasNewSession as Mock).mockResolvedValue(true)
      mockSkillTree(['skill-1'])
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readFileSync as Mock).mockReturnValue('test')
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'skill-1', description: 'Test' },
        content: ''
      })
      await skillService.discoverSkills()
      await assignDiscoveredSkills()
      await skillService.clearNewAgentSessionSkills('new-session-deleted')

      await expect(
        skillService.setActiveSkills('new-session-deleted', ['skill-1'])
      ).resolves.toEqual([])

      skillService.completeNewAgentSessionSkillsDeletion('new-session-deleted')

      await expect(
        skillService.setActiveSkills('new-session-deleted', ['skill-1'])
      ).resolves.toEqual(['skill-1'])
    })
  })

  describe('validateSkillNames', () => {
    beforeEach(async () => {
      mockSkillTree(['valid-skill'])
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readFileSync as Mock).mockReturnValue('test')
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'valid-skill', description: 'Test' },
        content: ''
      })
      await skillService.discoverSkills()
      await assignDiscoveredSkills()
    })

    it('should return empty array for all invalid names', async () => {
      const result = await skillService.validateSkillNames(['invalid1', 'invalid2'])

      expect(result).toEqual([])
    })
  })

  describe('getActiveSkillsAllowedTools', () => {
    beforeEach(async () => {
      mockSkillTree(['skill-with-tools'])
      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(fs.readFileSync as Mock).mockReturnValue('test')
      ;(matter as unknown as Mock).mockReturnValue({
        data: {
          name: 'skill-with-tools',
          description: 'Test',
          allowedTools: ['read_file', 'write_file']
        },
        content: ''
      })
      await skillService.discoverSkills()
      await assignDiscoveredSkills()
    })

    it('returns empty array for retired raw legacy conversations', async () => {
      const tools = await skillService.getActiveSkillsAllowedTools('conv-123')

      expect(tools).toEqual([])
    })
  })

  describe('watchSkillFiles', () => {
    it('preserves bindings across an atomic-save delete and create sequence', async () => {
      mockSkillTree(['skill-a'])
      ;(matter as unknown as Mock).mockReturnValue({
        data: { name: 'skill-a', description: 'Skill A' },
        content: '# Skill A'
      })
      await skillService.discoverSkills()
      await skillService.setSkillAssignment('deepchat', 'skill-a', true)
      const metadataCache = (skillService as any).metadataCache as Map<string, SkillMetadata>
      const metadata = metadataCache.get('skill-a')!
      const stateBefore = structuredClone(
        configSettings.get('skills.managementState') as Record<string, unknown>
      )

      await skillService.watchSkillFiles()
      const watcher = fakeWatcherService.watchers.at(-1)
      ;(fs.existsSync as Mock).mockImplementation((target: string) => target !== metadata.path)
      await watcher?.emit([{ type: 'delete', path: metadata.path }])

      expect(metadataCache.has('skill-a')).toBe(false)
      expect(configSettings.get('skills.managementState')).toEqual(stateBefore)

      ;(fs.existsSync as Mock).mockReturnValue(true)
      ;(skillService as any).parseSkillMetadata = vi.fn().mockResolvedValue(metadata)
      await watcher?.emit([{ type: 'create', path: metadata.path }])

      expect(metadataCache.get('skill-a')).toEqual(metadata)
      expect(
        (configSettings.get('skills.managementState') as any).agents.deepchat.bindings['skill-a']
          .assigned
      ).toBe(true)
    })

    it('keeps the first cached entry when a changed skill renames to a duplicate name', async () => {
      const metadataCache = (skillService as any).metadataCache as Map<string, SkillMetadata>
      const originalMetadata = createSkillMetadata('skill-a', 'skill-a')
      const existingDuplicate = createSkillMetadata('skill-b', 'skill-b')

      metadataCache.set(originalMetadata.name, originalMetadata)
      metadataCache.set(existingDuplicate.name, existingDuplicate)
      ;(skillService as any).parseSkillMetadata = vi
        .fn()
        .mockResolvedValue(createSkillMetadata('skill-b', 'skill-a'))

      await skillService.watchSkillFiles()
      const watcher = fakeWatcherService.watchers.at(-1)

      await watcher?.emit([{ type: 'update', path: originalMetadata.path }])

      expect(metadataCache.has('skill-a')).toBe(false)
      expect(metadataCache.get('skill-b')).toEqual(existingDuplicate)
      expect(logger.warn).toHaveBeenCalledWith(
        '[SkillService] Duplicate skill name discovered. Keeping the first entry.',
        expect.objectContaining({
          name: 'skill-b',
          path: originalMetadata.path,
          existingPath: existingDuplicate.path
        })
      )
      expect(publishDeepchatEventMock).not.toHaveBeenCalled()
    })
  })

  describe('stopWatching', () => {
    it('should stop the file watcher', async () => {
      await skillService.watchSkillFiles()
      await skillService.stopWatching()

      // Watcher should be null after stopping
      await skillService.watchSkillFiles()
      expect(fakeWatcherService.service.watch).toHaveBeenCalledTimes(2)
    })
  })

  describe('destroy', () => {
    it('should cleanup all resources', async () => {
      await skillService.watchSkillFiles()
      await skillService.destroy()

      await expect(skillService.watchSkillFiles()).rejects.toThrow('SkillService is shutting down')
      expect(fakeWatcherService.service.watch).toHaveBeenCalledOnce()
    })
  })
})

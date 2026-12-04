import { describe, it, expect, vi, beforeEach, Mock } from 'vitest'
import { KnowledgeService } from '../../../src/main/knowledge'
import type { FileValidationResult } from '../../../src/shared/types/knowledge'
import { KnowledgeDatabase } from '../../../src/main/knowledge/database/knowledgeDatabase'
import { KnowledgeBase } from '../../../src/main/knowledge/knowledgeBase'

// Mock all external dependencies
vi.mock('electron', () => ({
  app: {
    getPath: vi.fn().mockReturnValue('/mock/user/data'),
    getAppPath: vi.fn().mockReturnValue('/mock/app/path')
  }
}))

vi.mock('fs', () => ({
  default: {
    existsSync: vi.fn().mockReturnValue(false),
    mkdirSync: vi.fn(),
    rmSync: vi.fn()
  }
}))

vi.mock('path', () => ({
  default: {
    join: vi.fn((...args) => args.join('/'))
  }
}))

// Mock KnowledgeDatabase
vi.mock('../../../src/main/knowledge/database/knowledgeDatabase', () => ({
  KnowledgeDatabase: vi.fn().mockImplementation(function () {
    return {
      open: vi.fn(),
      initialize: vi.fn(),
      close: vi.fn()
    }
  })
}))

// Mock KnowledgeBase
vi.mock('../../../src/main/knowledge/knowledgeBase', () => ({
  KnowledgeBase: vi.fn().mockImplementation(function KnowledgeBase() {
    return {
      addFile: vi.fn(),
      deleteFile: vi.fn(),
      reAddFile: vi.fn(),
      queryFile: vi.fn(),
      listFiles: vi.fn().mockResolvedValue([]),
      close: vi.fn(),
      destroy: vi.fn(),
      similarityQuery: vi.fn(),
      pauseAllRunningTasks: vi.fn(),
      resumeAllPausedTasks: vi.fn(),
      updateConfig: vi.fn()
    }
  })
}))

// Mock KnowledgeTaskQueue
vi.mock('../../../src/main/knowledge/taskQueue', () => ({
  KnowledgeTaskQueue: vi.fn().mockImplementation(function KnowledgeTaskQueue() {
    return {
      getStatus: vi.fn().mockReturnValue({ totalTasks: 0 })
    }
  })
}))

// Mock text splitters
vi.mock('../../../src/main/lib/textsplitters', () => ({
  RecursiveCharacterTextSplitter: {
    getSeparatorsForLanguage: vi.fn().mockReturnValue(['\n\n', '\n', ' ', ''])
  },
  SupportedTextSplitterLanguages: ['javascript', 'python', 'markdown']
}))

// Mock vector utils
vi.mock('../../../src/main/utils/vector', () => ({
  getMetric: vi.fn().mockReturnValue('cosine')
}))

// Mock the dependencies
const mockProviderSettings = {
  getKnowledgeConfigs: vi.fn(),
  diffKnowledgeConfigs: vi.fn(),
  setKnowledgeConfigs: vi.fn()
} as any

const mockFileService = {
  validateFileForKnowledgeBase: vi.fn(),
  getSupportedExtensions: vi.fn()
} as any

const mockDialogPresenter = {
  showDialog: vi.fn()
} as any

const mockProviderRuntime = {
  getEmbeddings: vi.fn()
} as any

const mockEvents = {
  publishFileUpdated: vi.fn(),
  publishFileProgress: vi.fn()
}

const createKnowledgeConfig = (id: string) => ({
  id,
  description: 'Local docs',
  embedding: {
    providerId: 'openai',
    modelId: 'text-embedding-3-small'
  },
  dimensions: 1536,
  normalized: true,
  fragmentsNumber: 6,
  enabled: true
})

describe('KnowledgeService Validation Methods', () => {
  let knowledgeService: KnowledgeService
  const mockDbDir = '/mock/db/dir'

  beforeEach(() => {
    vi.clearAllMocks()
    ;(
      KnowledgeDatabase as unknown as {
        mockImplementation: (factory: () => unknown) => void
      }
    ).mockImplementation(function KnowledgeDatabase() {
      return {
        open: vi.fn(),
        initialize: vi.fn(),
        close: vi.fn()
      }
    })
    ;(
      KnowledgeBase as unknown as {
        mockImplementation: (factory: () => unknown) => void
      }
    ).mockImplementation(function KnowledgeBase() {
      return {
        addFile: vi.fn(),
        deleteFile: vi.fn(),
        reAddFile: vi.fn(),
        queryFile: vi.fn(),
        listFiles: vi.fn().mockResolvedValue([]),
        close: vi.fn(),
        destroy: vi.fn(),
        similarityQuery: vi.fn(),
        pauseAllRunningTasks: vi.fn(),
        resumeAllPausedTasks: vi.fn(),
        updateConfig: vi.fn()
      }
    })
    ;(mockProviderSettings.getKnowledgeConfigs as Mock).mockReturnValue([])
    knowledgeService = new KnowledgeService({
      config: mockProviderSettings,
      storageRoot: mockDbDir,
      files: mockFileService,
      dialog: mockDialogPresenter,
      embeddings: mockProviderRuntime,
      events: mockEvents
    })
  })

  describe('validateFile', () => {
    it('should handle validation failure for unsupported file', async () => {
      const mockFilePath = '/path/to/unsupported.xyz'
      const mockValidationResult: FileValidationResult = {
        isSupported: false,
        error: 'Unsupported file type',
        suggestedExtensions: ['txt', 'md', 'pdf']
      }

      ;(mockFileService.validateFileForKnowledgeBase as Mock).mockResolvedValue(
        mockValidationResult
      )

      const result = await knowledgeService.validateFile(mockFilePath)

      expect(mockFileService.validateFileForKnowledgeBase).toHaveBeenCalledWith(mockFilePath)
      expect(result).toEqual(mockValidationResult)
      expect(result.isSupported).toBe(false)
      expect(result.error).toBe('Unsupported file type')
    })
  })

  describe('getSupportedFileExtensions', () => {
    it('should return fallback extensions when FileService fails', async () => {
      const mockError = new Error('FileService error')
      ;(mockFileService.getSupportedExtensions as Mock).mockImplementation(() => {
        throw mockError
      })

      const result = await knowledgeService.getSupportedFileExtensions()

      expect(mockFileService.getSupportedExtensions).toHaveBeenCalled()
      expect(result).toEqual([
        'c',
        'cpp',
        'css',
        'csv',
        'docx',
        'h',
        'html',
        'java',
        'js',
        'json',
        'markdown',
        'md',
        'pdf',
        'pptx',
        'py',
        'ts',
        'txt',
        'xlsx',
        'xml',
        'yaml',
        'yml'
      ])
    })
  })

  describe('integration with existing methods', () => {
    it('should reuse one store creation when listFiles is called concurrently', async () => {
      const config = createKnowledgeConfig('knowledge-1')
      ;(mockProviderSettings.getKnowledgeConfigs as Mock).mockReturnValue([config])
      const openKnowledgeDatabase = vi.fn().mockImplementation(
        () =>
          new Promise((resolve) => {
            setTimeout(() => resolve({}), 0)
          })
      )
      ;(knowledgeService as any).openKnowledgeDatabase = openKnowledgeDatabase

      const results = await Promise.all([
        knowledgeService.listFiles(config.id),
        knowledgeService.listFiles(config.id)
      ])

      expect(results).toEqual([[], []])
      expect(openKnowledgeDatabase).toHaveBeenCalledTimes(1)
    })
  })
})

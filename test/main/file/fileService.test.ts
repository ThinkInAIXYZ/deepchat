import { describe, it, expect, beforeEach, vi, Mock } from 'vitest'
import { FileService } from '../../../src/main/file'
import { IFileValidationService } from '../../../src/main/file/validation'

// Mock all external dependencies
const mockSettings = { get: vi.fn() }

vi.mock('electron', () => ({
  app: {
    getPath: vi.fn().mockReturnValue('/mock/user/data')
  }
}))

vi.mock('fs/promises', () => ({
  default: {
    mkdir: vi.fn().mockResolvedValue(undefined),
    readFile: vi.fn(),
    writeFile: vi.fn(),
    unlink: vi.fn(),
    stat: vi.fn()
  }
}))

vi.mock('path', () => ({
  default: {
    join: vi.fn((...args) => args.join('/')),
    extname: vi.fn(),
    dirname: vi.fn()
  }
}))

vi.mock('../../../src/main/file/validation')
vi.mock('../../../src/main/file/mime')
vi.mock('../../../src/main/file/adapters/BaseFileAdapter')
vi.mock('../../../src/main/file/adapters/DirectoryAdapter')
vi.mock('../../../src/main/file/adapters/UnsupportFileAdapter')
vi.mock('../../../src/main/file/adapters/ImageFileAdapter')
vi.mock('tokenx')
vi.mock('nanoid')

describe('FileService Integration with FileValidationService', () => {
  let fileService: FileService
  let mockFileValidationService: IFileValidationService
  let mockValidateFile: Mock
  let mockGetSupportedExtensions: Mock

  beforeEach(() => {
    vi.clearAllMocks()

    // Create mock FileValidationService
    mockValidateFile = vi.fn()
    mockGetSupportedExtensions = vi.fn()

    mockFileValidationService = {
      validateFile: mockValidateFile,
      getSupportedExtensions: mockGetSupportedExtensions,
      getSupportedMimeTypes: vi.fn()
    }

    // Create FileService with mocked service
    fileService = new FileService(mockSettings, mockFileValidationService)
  })

  it('rejects private-network URLs for both image actions before opening a dialog or writing the clipboard', async () => {
    const image = { source: 'http://127.0.0.1/image.png' }
    await expect(fileService.saveImage(image)).rejects.toThrow('non-public address')
    await expect(fileService.copyImage(image)).rejects.toThrow('non-public address')
  })

  describe('validateFileForKnowledgeBase', () => {
    it('should handle validation service errors gracefully', async () => {
      const errorMessage = 'MIME type detection failed'
      mockValidateFile.mockRejectedValue(new Error(errorMessage))
      mockGetSupportedExtensions.mockReturnValue(['txt', 'md', 'pdf'])

      const result = await fileService.validateFileForKnowledgeBase('/path/to/file.txt')

      expect(result.isSupported).toBe(false)
      expect(result.error).toBe(`Validation failed: ${errorMessage}`)
      expect(result.suggestedExtensions).toEqual(['txt', 'md', 'pdf'])
    })
  })

  describe('getSupportedExtensions', () => {
    it('should return fallback extensions when service fails', () => {
      mockGetSupportedExtensions.mockImplementation(() => {
        throw new Error('Service unavailable')
      })

      const result = fileService.getSupportedExtensions()

      expect(result).toContain('txt')
      expect(result).toContain('md')
      expect(result).toContain('pdf')
      expect(result).toContain('json')
      expect(Array.isArray(result)).toBe(true)
      expect(result.length).toBeGreaterThan(0)
    })
  })

  describe('error handling', () => {
    it('should log errors when getting supported extensions fails', () => {
      const consoleSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
      const error = new Error('Extensions error')
      mockGetSupportedExtensions.mockImplementation(() => {
        throw error
      })

      fileService.getSupportedExtensions()

      expect(consoleSpy).toHaveBeenCalledWith('Error getting supported extensions:', error)

      consoleSpy.mockRestore()
    })
  })
})

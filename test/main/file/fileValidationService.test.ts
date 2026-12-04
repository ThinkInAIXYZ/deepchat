import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { FileValidationService, FileValidationResult } from '../../../src/main/file/validation'
import { getMimeTypeAdapterMap, detectMimeType } from '../../../src/main/file/mime'
import { AudioFileAdapter } from '../../../src/main/file/adapters/AudioFileAdapter'
import { ImageFileAdapter } from '../../../src/main/file/adapters/ImageFileAdapter'
import { UnsupportFileAdapter } from '../../../src/main/file/adapters/UnsupportFileAdapter'
import { TextFileAdapter } from '../../../src/main/file/adapters/TextFileAdapter'
import { CodeFileAdapter } from '../../../src/main/file/adapters/CodeFileAdapter'
import { PdfFileAdapter } from '../../../src/main/file/adapters/PdfFileAdapter'
import fs from 'fs/promises'
import path from 'path'
import os from 'os'

// Mock the mime detection module
vi.mock('../../../src/main/file/mime', () => ({
  detectMimeType: vi.fn(),
  getMimeTypeAdapterMap: vi.fn()
}))

describe('FileValidationService', () => {
  let service: FileValidationService
  let tempDir: string
  let testFile: string

  beforeEach(async () => {
    // Create a temporary directory for testing
    tempDir = await fs.mkdtemp(path.join(os.tmpdir(), 'file-validation-test-'))
    testFile = path.join(tempDir, 'test.txt')
    await fs.writeFile(testFile, 'Test content', 'utf-8')

    service = new FileValidationService()

    // Setup default mock for getMimeTypeAdapterMap
    const mockAdapterMap = new Map([
      ['text/plain', TextFileAdapter],
      ['text/markdown', TextFileAdapter],
      ['application/pdf', PdfFileAdapter],
      ['application/javascript', CodeFileAdapter],
      ['image/jpeg', ImageFileAdapter],
      ['image/png', ImageFileAdapter],
      ['audio/mp3', AudioFileAdapter],
      ['audio/wav', AudioFileAdapter],
      ['application/octet-stream', UnsupportFileAdapter],
      ['text/*', TextFileAdapter],
      ['image/*', ImageFileAdapter],
      ['audio/*', AudioFileAdapter]
    ])

    vi.mocked(getMimeTypeAdapterMap).mockReturnValue(mockAdapterMap)
  })

  afterEach(async () => {
    // Clean up temporary directory
    await fs.rm(tempDir, { recursive: true, force: true })
    vi.clearAllMocks()
  })

  describe('validateFile', () => {
    it('should reject audio files', async () => {
      vi.mocked(detectMimeType).mockResolvedValue('audio/mp3')

      const result = await service.validateFile(testFile)

      expect(result.isSupported).toBe(false)
      expect(result.mimeType).toBe('audio/mp3')
      expect(result.adapterType).toBe('AudioFileAdapter')
      expect(result.error).toContain('File type not supported for knowledge base processing')
      expect(result.suggestedExtensions).toBeDefined()
    })
  })

  describe('getSupportedExtensions', () => {
    it('should include common text extensions', () => {
      const extensions = service.getSupportedExtensions()

      expect(extensions).toContain('md')
      expect(extensions).toContain('markdown')
      expect(extensions).toContain('txt')
      expect(extensions).toContain('json')
      expect(extensions).toContain('yaml')
      expect(extensions).toContain('yml')
      expect(extensions).toContain('xml')
    })
  })

  describe('getSupportedMimeTypes', () => {
    it('should return list of supported MIME types', () => {
      const mimeTypes = service.getSupportedMimeTypes()

      expect(mimeTypes).toBeInstanceOf(Array)
      expect(mimeTypes.length).toBeGreaterThan(0)
      expect(mimeTypes).toContain('text/plain')
      expect(mimeTypes).toContain('text/markdown')
      expect(mimeTypes).toContain('application/pdf')
      expect(mimeTypes).toContain('application/javascript')
    })
  })

  describe('error handling and edge cases', () => {
    it('should provide suggested extensions on validation failure', async () => {
      vi.mocked(detectMimeType).mockResolvedValue('audio/mp3')

      const result = await service.validateFile(testFile)

      expect(result.isSupported).toBe(false)
      expect(result.suggestedExtensions).toBeDefined()
      expect(result.suggestedExtensions!.length).toBeGreaterThan(0)
    })
  })
})

import { FileAdapterConstructor } from './adapters/FileAdapterConstructor'
import { getMimeTypeAdapterMap, detectMimeType } from './mime'
import { UnsupportFileAdapter } from './adapters/UnsupportFileAdapter'
import { extension as mimeTypesExtension } from 'es-mime-types'
import type { FileValidationResult } from '@shared/types/knowledge'

export type { FileValidationResult } from '@shared/types/knowledge'

export interface IFileValidationService {
  validateFile(filePath: string): Promise<FileValidationResult>
  getSupportedExtensions(): string[]
  getSupportedMimeTypes(): string[]
}

export class FileValidationService implements IFileValidationService {
  private excludedAdapters = [
    'AudioFileAdapter',
    'ImageFileAdapter',
    'UnsupportFileAdapter',
    'DirectoryAdapter'
  ]

  constructor() {}

  async validateFile(filePath: string): Promise<FileValidationResult> {
    try {
      const mimeType = await detectMimeType(filePath)

      if (!mimeType) {
        return {
          isSupported: false,
          error: 'Could not determine file type',
          suggestedExtensions: this.getSupportedExtensions()
        }
      }

      const adapterMap = getMimeTypeAdapterMap()
      const AdapterConstructor = this.findAdapterForMimeType(mimeType, adapterMap)

      if (!AdapterConstructor) {
        return {
          isSupported: false,
          mimeType,
          error: 'File type not supported for knowledge base processing',
          suggestedExtensions: this.getSupportedExtensions()
        }
      }

      const isSupported = this.isAdapterSupported(AdapterConstructor)
      const adapterType = AdapterConstructor.name

      if (!isSupported) {
        return {
          isSupported: false,
          mimeType,
          adapterType,
          error: 'File type not supported for knowledge base processing',
          suggestedExtensions: this.getSupportedExtensions()
        }
      }

      return {
        isSupported: true,
        mimeType,
        adapterType
      }
    } catch (error) {
      return {
        isSupported: false,
        error: `Error validating file: ${error instanceof Error ? error.message : 'Unknown error'}`,
        suggestedExtensions: this.getSupportedExtensions()
      }
    }
  }

  private isAdapterSupported(adapterConstructor: FileAdapterConstructor): boolean {
    const adapterName = adapterConstructor.name
    return !this.excludedAdapters.includes(adapterName)
  }

  private findAdapterForMimeType(
    mimeType: string,
    adapterMap: Map<string, FileAdapterConstructor>
  ): FileAdapterConstructor | undefined {
    const exactMatch = adapterMap.get(mimeType)
    if (exactMatch) {
      return exactMatch
    }

    const type = mimeType.split('/')[0]
    const wildcardMatch = adapterMap.get(`${type}/*`)

    if (wildcardMatch) {
      return wildcardMatch
    }

    return UnsupportFileAdapter
  }

  getSupportedExtensions(): string[] {
    try {
      const adapterMap = getMimeTypeAdapterMap()
      const supportedExtensions = new Set<string>()

      for (const [mimeType, AdapterConstructor] of adapterMap.entries()) {
        if (!this.isAdapterSupported(AdapterConstructor) || mimeType.includes('*')) {
          continue
        }

        const extension = mimeTypesExtension(mimeType)
        if (extension) {
          supportedExtensions.add(extension)
        }
      }

      const commonExtensions = [
        'csv',
        'docm',
        'docx',
        'dotm',
        'dotx',
        'html',
        'json',
        'md',
        'markdown',
        'odp',
        'ods',
        'odt',
        'pdf',
        'pptm',
        'pptx',
        'rtf',
        'tsv',
        'txt',
        'xls',
        'xlsb',
        'xlsm',
        'xlsx',
        'xltm',
        'xltx',
        'xml',
        'yaml',
        'yml'
      ]
      commonExtensions.forEach((ext) => supportedExtensions.add(ext))

      return Array.from(supportedExtensions).sort()
    } catch (error) {
      console.error('Error getting supported extensions:', error)
      return [
        'txt',
        'md',
        'markdown',
        'pdf',
        'rtf',
        'docx',
        'docm',
        'dotx',
        'dotm',
        'pptx',
        'pptm',
        'ppsx',
        'ppsm',
        'xlsx',
        'xls',
        'xlsm',
        'xlsb',
        'ods',
        'odt',
        'odp',
        'csv',
        'tsv',
        'json',
        'yaml',
        'yml',
        'xml',
        'js',
        'ts',
        'py',
        'java',
        'cpp',
        'c',
        'h',
        'css',
        'html'
      ].sort()
    }
  }

  getSupportedMimeTypes(): string[] {
    try {
      const adapterMap = getMimeTypeAdapterMap()
      const supportedMimeTypes: string[] = []

      for (const [mimeType, AdapterConstructor] of adapterMap.entries()) {
        if (!this.isAdapterSupported(AdapterConstructor) || mimeType.includes('*')) {
          continue
        }

        supportedMimeTypes.push(mimeType)
      }

      return supportedMimeTypes.sort()
    } catch (error) {
      console.error('Error getting supported MIME types:', error)
      return [
        'text/plain',
        'text/markdown',
        'application/pdf',
        'application/rtf',
        'application/msword',
        'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
        'application/vnd.ms-word.document.macroenabled.12',
        'application/vnd.openxmlformats-officedocument.wordprocessingml.template',
        'application/vnd.ms-powerpoint',
        'application/vnd.openxmlformats-officedocument.presentationml.presentation',
        'application/vnd.ms-powerpoint.presentation.macroenabled.12',
        'application/vnd.openxmlformats-officedocument.presentationml.slideshow',
        'application/vnd.ms-excel',
        'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
        'application/vnd.ms-excel.sheet.macroenabled.12',
        'application/vnd.ms-excel.sheet.binary.macroenabled.12',
        'application/vnd.oasis.opendocument.text',
        'application/vnd.oasis.opendocument.presentation',
        'application/vnd.oasis.opendocument.spreadsheet',
        'text/csv',
        'text/tab-separated-values',
        'application/json',
        'application/javascript',
        'text/html',
        'text/css'
      ].sort()
    }
  }
}

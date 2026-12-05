import logger from '@shared/logger'
import fs from 'node:fs'
import path from 'node:path'

import type {
  BuiltinKnowledgeConfig,
  FileValidationResult,
  KnowledgeFileMessage,
  KnowledgeFileResult,
  KnowledgeServicePort,
  QueryResult
} from '@shared/types/knowledge'
import { KnowledgeDatabase } from './database/knowledgeDatabase'
import { KnowledgeBase } from './knowledgeBase'
import { KnowledgeTaskQueue } from './taskQueue'
import { getMetric } from '@/utils/vector'
import { DIALOG_WARN } from '@shared/dialog'
import {
  RecursiveCharacterTextSplitter,
  SupportedTextSplitterLanguages,
  type SupportedTextSplitterLanguage
} from '@/lib/textsplitters'
import { isBuiltinKnowledgeSupported } from './support'
import type { KnowledgeEventPublisher, KnowledgeServiceDeps } from './ports'

function diffKnowledgeConfigs(
  previous: BuiltinKnowledgeConfig[],
  current: BuiltinKnowledgeConfig[]
) {
  const previousById = new Map(previous.map((config) => [config.id, config]))
  const currentIds = new Set(current.map((config) => config.id))
  return {
    added: current.filter((config) => !previousById.has(config.id)),
    deleted: previous.filter((config) => !currentIds.has(config.id)),
    updated: current.filter((config) => {
      const oldConfig = previousById.get(config.id)
      return oldConfig !== undefined && JSON.stringify(config) !== JSON.stringify(oldConfig)
    })
  }
}

export class KnowledgeService implements KnowledgeServicePort {
  private readonly storageDir

  private readonly configPort: KnowledgeServiceDeps['config']

  private readonly filePort: KnowledgeServiceDeps['files']
  private readonly dialogPort: KnowledgeServiceDeps['dialog']
  private readonly embeddingPort: KnowledgeServiceDeps['embeddings']
  private readonly events: KnowledgeEventPublisher

  private readonly taskQueue: KnowledgeTaskQueue

  private readonly knowledgeBases: Map<string, KnowledgeBase>
  private readonly knowledgeBaseInitializations: Map<string, Promise<KnowledgeBase>>

  private knowledgeConfigSnapshot: BuiltinKnowledgeConfig[]

  constructor(deps: KnowledgeServiceDeps) {
    logger.info('[RAG] Initializing Built-in Knowledge Service')
    this.configPort = deps.config
    this.filePort = deps.files
    this.dialogPort = deps.dialog
    this.embeddingPort = deps.embeddings
    this.events = deps.events
    this.storageDir = path.join(deps.storageRoot, 'KnowledgeBase')
    this.taskQueue = new KnowledgeTaskQueue()
    this.knowledgeBases = new Map()
    this.knowledgeBaseInitializations = new Map()
    this.knowledgeConfigSnapshot = this.configPort.getKnowledgeConfigs() ?? []

    this.initStorageDir()
  }

  private initStorageDir = (): void => {
    if (!fs.existsSync(this.storageDir)) {
      fs.mkdirSync(this.storageDir, { recursive: true })
    }
  }

  async syncConfigChanges(): Promise<void> {
    const configs = this.configPort.getKnowledgeConfigs() ?? []
    const diffs = diffKnowledgeConfigs(this.knowledgeConfigSnapshot, configs)
    this.knowledgeConfigSnapshot = configs

    if (diffs.deleted.length > 0) {
      await Promise.all(diffs.deleted.map((config) => this.delete(config.id)))
    }

    if (diffs.added.length > 0) {
      diffs.added.forEach((config) => {
        logger.info(`[RAG] New knowledge config added: ${config.id}`)
      })
    }

    if (diffs.updated.length > 0) {
      await Promise.all(
        diffs.updated.map((config) => {
          logger.info(`[RAG] Knowledge config updated: ${config.id}`)
          return this.update(config)
        })
      )
    }
  }

  isSupported = async (): Promise<boolean> => {
    return isBuiltinKnowledgeSupported()
  }

  create = async (config: BuiltinKnowledgeConfig): Promise<void> => {
    await this.createKnowledgeBase(config)
  }

  update = async (config: BuiltinKnowledgeConfig): Promise<void> => {
    if (config.enabled) {
      const rag = this.getKnowledgeBase(config.id)
      if (rag) {
        rag.updateConfig(config)
        return
      }

      const initializingRag = await this.knowledgeBaseInitializations
        .get(config.id)
        ?.catch(() => undefined)
      if (initializingRag) {
        initializingRag.updateConfig(config)
      }
    } else {
      await this.closeKnowledgeBaseIfExists(config.id)
    }
  }

  delete = async (id: string): Promise<void> => {
    try {
      const initializingRag = await this.knowledgeBaseInitializations
        .get(id)
        ?.catch(() => undefined)
      this.knowledgeBaseInitializations.delete(id)
      const cachedRag = this.getKnowledgeBase(id)
      const rag = cachedRag ?? initializingRag

      if (rag) {
        await rag.destroy()
        return
      }

      const dbPath = path.join(this.storageDir, id)
      if (fs.existsSync(dbPath)) {
        fs.rmSync(dbPath, { recursive: true })
      }
      if (fs.existsSync(dbPath + '.wal')) {
        fs.rmSync(dbPath + '.wal', { recursive: true })
      }
    } finally {
      this.knowledgeBases.delete(id)
      this.knowledgeBaseInitializations.delete(id)
    }
  }

  private createKnowledgeBase = async (config: BuiltinKnowledgeConfig): Promise<KnowledgeBase> => {
    const cachedRag = this.getKnowledgeBase(config.id)
    if (cachedRag) {
      cachedRag.updateConfig(config)
      return cachedRag
    }

    const initializingRag = this.knowledgeBaseInitializations.get(config.id)
    if (initializingRag) {
      const rag = await initializingRag
      rag.updateConfig(config)
      return rag
    }

    const initTask = (async () => {
      const db = await this.openKnowledgeDatabase(config.id, config.dimensions, config.normalized)
      try {
        const rag = new KnowledgeBase(
          db,
          config,
          this.taskQueue,
          this.filePort,
          this.embeddingPort,
          this.events
        )
        this.knowledgeBases.set(config.id, rag)
        return rag
      } catch (e) {
        try {
          await db.close()
        } catch (closeError) {
          console.error(
            '[RAG] Failed to close vector database after knowledge base error:',
            closeError
          )
        }
        throw e
      }
    })()

    this.knowledgeBaseInitializations.set(config.id, initTask)

    try {
      return await initTask
    } finally {
      if (this.knowledgeBaseInitializations.get(config.id) === initTask) {
        this.knowledgeBaseInitializations.delete(config.id)
      }
    }
  }

  private getKnowledgeBase = (id: string): KnowledgeBase | null => {
    if (this.knowledgeBases.has(id)) {
      return this.knowledgeBases.get(id) as KnowledgeBase
    }
    return null
  }

  private getOrCreateKnowledgeBase = async (id: string): Promise<KnowledgeBase> => {
    if (this.knowledgeBases.has(id)) {
      return this.knowledgeBases.get(id) as KnowledgeBase
    }
    const configs = this.configPort.getKnowledgeConfigs()
    const config = configs.find((cfg) => cfg.id === id)
    if (!config) {
      throw new Error(`Knowledge config not found for id: ${id}`)
    }

    return await this.createKnowledgeBase(config)
  }

  private closeKnowledgeBaseIfExists = async (id: string): Promise<void> => {
    const initializingRag = await this.knowledgeBaseInitializations.get(id)?.catch(() => undefined)
    const rag = this.getKnowledgeBase(id) ?? initializingRag
    try {
      if (rag) {
        await rag.close()
      }
    } finally {
      this.knowledgeBases.delete(id)
    }
  }

  private openKnowledgeDatabase = async (
    id: string,
    dimensions: number,
    normalized: boolean
  ): Promise<KnowledgeDatabase> => {
    const dbPath = path.join(this.storageDir, id)
    if (fs.existsSync(dbPath)) {
      const db = new KnowledgeDatabase(dbPath)
      await db.open()
      return db
    }
    const db = new KnowledgeDatabase(dbPath)
    await db.initialize(dimensions, {
      metric: getMetric(normalized)
    })
    return db
  }

  async addFile(id: string, filePath: string): Promise<KnowledgeFileResult> {
    try {
      const rag = await this.getOrCreateKnowledgeBase(id)
      return await rag.addFile(filePath)
    } catch (err) {
      return {
        error: `添加文件失败: ${err instanceof Error ? err.message : String(err)}`
      }
    }
  }

  async deleteFile(id: string, fileId: string): Promise<void> {
    const rag = await this.getOrCreateKnowledgeBase(id)
    await rag.deleteFile(fileId)
  }

  async reAddFile(id: string, fileId: string): Promise<KnowledgeFileResult> {
    try {
      const rag = await this.getOrCreateKnowledgeBase(id)
      return await rag.reAddFile(fileId)
    } catch (err) {
      return {
        error: `重新添加文件失败: ${err instanceof Error ? err.message : String(err)}`
      }
    }
  }

  async queryFile(id: string, fileId: string): Promise<KnowledgeFileMessage | null> {
    const rag = await this.getOrCreateKnowledgeBase(id)
    return await rag.queryFile(fileId)
  }

  async listFiles(id: string): Promise<KnowledgeFileMessage[]> {
    const rag = await this.getOrCreateKnowledgeBase(id)
    return await rag.listFiles()
  }

  async closeAll(): Promise<void> {
    const initializingRags = await Promise.allSettled(this.knowledgeBaseInitializations.values())
    const stores = new Set<KnowledgeBase>(this.knowledgeBases.values())

    for (const result of initializingRags) {
      if (result.status === 'fulfilled') {
        stores.add(result.value)
      }
    }

    await Promise.all(Array.from(stores).map((rag) => rag.close()))
    this.knowledgeBases.clear()
    this.knowledgeBaseInitializations.clear()
  }

  async confirmShutdown(): Promise<boolean> {
    const status = this.taskQueue.getStatus()
    if (status.totalTasks === 0) {
      return true
    }
    const choice = await this.dialogPort.showDialog({
      title: 'settings.knowledgeBase.dialog.beforequit.title',
      description: 'settings.knowledgeBase.dialog.beforequit.description',
      icon: DIALOG_WARN,
      buttons: [
        { key: 'cancel', label: 'settings.knowledgeBase.dialog.beforequit.cancel' },
        { key: 'confirm', label: 'settings.knowledgeBase.dialog.beforequit.confirm', default: true }
      ],
      timeout: 10000,
      i18n: true
    })
    return choice === 'confirm'
  }

  async destroy(): Promise<void> {
    await this.closeAll()
    this.taskQueue.destroy()
  }

  async similarityQuery(id: string, key: string): Promise<QueryResult[]> {
    const rag = await this.getOrCreateKnowledgeBase(id)
    return await rag.similarityQuery(key)
  }

  async getTaskQueueStatus() {
    return this.taskQueue.getStatus()
  }

  async pauseAllRunningTasks(id: string): Promise<void> {
    const rag = await this.getOrCreateKnowledgeBase(id)
    await rag.pauseAllRunningTasks()
  }

  async resumeAllPausedTasks(id: string): Promise<void> {
    const rag = await this.getOrCreateKnowledgeBase(id)
    await rag.resumeAllPausedTasks()
  }

  async getSupportedLanguages(): Promise<string[]> {
    return [...SupportedTextSplitterLanguages]
  }

  separators: string[] = ['\n\n', '\n', ' ', '']

  async getSeparatorsForLanguage(language: string): Promise<string[]> {
    try {
      return RecursiveCharacterTextSplitter.getSeparatorsForLanguage(
        language as SupportedTextSplitterLanguage
      )
    } catch {
      return this.separators
    }
  }

  async validateFile(filePath: string): Promise<FileValidationResult> {
    try {
      logger.info(`[RAG] Validating file for knowledge base: ${filePath}`)
      const result = await this.filePort.validateFileForKnowledgeBase(filePath)

      if (!result.isSupported) {
        console.warn(`[RAG] File validation failed for ${filePath}: ${result.error}`)
      } else {
        logger.info(
          `[RAG] File validation successful for ${filePath}, MIME type: ${result.mimeType}`
        )
      }

      return result
    } catch (error) {
      const errorMessage = `File validation error: ${error instanceof Error ? error.message : 'Unknown error'}`
      console.error(`[RAG] ${errorMessage}`, error)

      return {
        isSupported: false,
        error: errorMessage,
        suggestedExtensions: await this.getSupportedFileExtensions()
      }
    }
  }

  async getSupportedFileExtensions(): Promise<string[]> {
    try {
      logger.info('[RAG] Getting supported file extensions')
      const extensions = this.filePort.getSupportedExtensions()
      logger.info(`[RAG] Retrieved ${extensions.length} supported extensions`)
      return extensions
    } catch (error) {
      const errorMessage = `Error getting supported extensions: ${error instanceof Error ? error.message : 'Unknown error'}`
      console.error(`[RAG] ${errorMessage}`, error)

      const fallbackExtensions = [
        'txt',
        'md',
        'markdown',
        'pdf',
        'docx',
        'pptx',
        'xlsx',
        'csv',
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

      console.warn(`[RAG] Using fallback extensions: ${fallbackExtensions.join(', ')}`)
      return fallbackExtensions
    }
  }
}

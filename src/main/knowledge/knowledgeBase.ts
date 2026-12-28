import logger from '@shared/logger'
import fs from 'node:fs'
import path from 'node:path'

import type {
  BuiltinKnowledgeConfig,
  KnowledgeChunkMessage,
  KnowledgeFileMessage,
  KnowledgeFileResult,
  QueryResult
} from '@shared/types/knowledge'
import { nanoid } from 'nanoid'
import { RecursiveCharacterTextSplitter } from '@/lib/textsplitters'
import { PDF_PAGE_SEPARATOR, sanitizeText } from '@/utils/strings'
import { getMetric, normalizeDistance } from '@/utils/vector'
import type {
  KnowledgeDatabasePort,
  KnowledgeEmbeddingPort,
  KnowledgeEventPublisher,
  KnowledgeFilePort,
  KnowledgeTaskQueuePort
} from './ports'

export class KnowledgeBase {
  private readonly database: KnowledgeDatabasePort
  private config: BuiltinKnowledgeConfig
  private readonly taskQueue: KnowledgeTaskQueuePort
  private readonly filePort: KnowledgeFilePort
  private readonly embeddingPort: KnowledgeEmbeddingPort
  private readonly events: KnowledgeEventPublisher
  private fileProgressMap = new Map<string, { completed: number; error: number; total: number }>()
  private fileQueueMap = new Map<string, Promise<void>>()

  private async enqueueFileTask(fileId: string, task: () => Promise<void>): Promise<void> {
    const last = this.fileQueueMap.get(fileId) ?? Promise.resolve()
    const next = last.then(task).catch((err) => {
      console.error(`[RAG] Error in queued task for file ${fileId}:`, err)
    })
    this.fileQueueMap.set(fileId, next)
    await next
  }

  constructor(
    database: KnowledgeDatabasePort,
    config: BuiltinKnowledgeConfig,
    taskQueue: KnowledgeTaskQueuePort,
    filePort: KnowledgeFilePort,
    embeddingPort: KnowledgeEmbeddingPort,
    events: KnowledgeEventPublisher
  ) {
    this.database = database
    this.config = config
    this.taskQueue = taskQueue
    this.filePort = filePort
    this.embeddingPort = embeddingPort
    this.events = events
  }

  getDatabase(): KnowledgeDatabasePort {
    return this.database
  }

  updateConfig(config: BuiltinKnowledgeConfig): void {
    this.config = config
  }

  async addFile(filePath: string, fileId?: string): Promise<KnowledgeFileResult> {
    try {
      if (fs.existsSync(filePath) === false) {
        throw new Error('文件不存在，请检查路径是否正确')
      }
      const existingFile = await this.database.queryFiles({
        path: filePath
      })
      if (!fileId && existingFile[0]) {
        return { data: existingFile[0] }
      }

      const mimeType = await this.filePort.getMimeType(filePath)
      const fileMessage = {
        id: fileId ?? nanoid(),
        name: path.basename(filePath) || 'unknown',
        path: filePath,
        mimeType,
        status: 'processing',
        uploadedAt: new Date().getTime(),
        metadata: {
          size: -1,
          totalChunks: 0
        }
      } as KnowledgeFileMessage

      if (fileId) {
        await this.enqueueFileTask(fileMessage.id, async () =>
          this.database.updateFile(fileMessage)
        )
      } else {
        await this.enqueueFileTask(fileMessage.id, async () =>
          this.database.insertFile(fileMessage)
        )
      }

      this.processFileAsync(fileMessage)

      return { data: fileMessage }
    } catch (error) {
      console.error(`[RAG] Error adding file ${filePath}:`, error)
      throw error
    }
  }

  private async processFileAsync(fileMessage: KnowledgeFileMessage): Promise<void> {
    try {
      const fileInfo = await this.filePort.prepareFileCompletely(
        fileMessage.path,
        fileMessage.mimeType,
        'origin'
      )

      fileMessage.name = fileInfo.name
      fileMessage.metadata = {
        size: fileInfo.metadata.fileSize,
        totalChunks: 0
      }

      const chunker = new RecursiveCharacterTextSplitter({
        chunkSize: this.config.chunkSize,
        chunkOverlap: this.config.chunkOverlap,
        separators: this.config.separators
      })
      const content = fileInfo.content ?? ''
      // A PDF without usable text still has the separators between its pages
      const ownText =
        fileMessage.mimeType === 'application/pdf'
          ? content.replaceAll(PDF_PAGE_SEPARATOR, '')
          : content
      const hasText = sanitizeText(ownText).length > 0
      const chunks = hasText ? await chunker.splitText(sanitizeText(content)) : []

      // Without chunks there is no task that would end the processing of the file
      if (chunks.length === 0) {
        fileMessage.status = 'error'
        fileMessage.metadata.errorReason =
          '无法读取文件或文件内容为空，请检查文件是否损坏或格式是否受支持'
        await this.enqueueFileTask(fileMessage.id, async () =>
          this.database.updateFile(fileMessage)
        )
        this.events.publishFileUpdated(fileMessage)
        return
      }

      fileMessage.metadata.totalChunks = chunks.length
      await this.enqueueFileTask(fileMessage.id, async () => this.database.updateFile(fileMessage))

      this.events.publishFileUpdated(fileMessage)

      const chunkMessages = chunks.map((content, index) => ({
        id: fileMessage.id + '_' + index,
        fileId: fileMessage.id,
        chunkIndex: index,
        content,
        status: 'processing'
      })) as KnowledgeChunkMessage[]

      await this.enqueueFileTask(fileMessage.id, async () =>
        this.database.insertChunks(chunkMessages)
      )

      this.fileProgressMap.set(fileMessage.id, { completed: 0, error: 0, total: chunks.length })

      for (const chunkMsg of chunkMessages) {
        const chunkTask = {
          id: `chunk_${chunkMsg.id}`,
          payload: {
            knowledgeBaseId: this.config.id,
            fileId: fileMessage.id,
            chunkId: chunkMsg.id,
            taskType: 'chunk_processing',
            metadata: {
              content: chunkMsg.content,
              chunkIndex: chunkMsg.chunkIndex
            }
          },
          run: async ({ signal }) => this.processChunkTask(chunkMsg, signal),
          onSuccess: () => this.handleChunkCompletion(chunkMsg.id, fileMessage.id),
          onError: (error: Error) =>
            this.handleChunkError(chunkMsg.id, fileMessage.id, error.message),
          onTerminate: () => logger.info(`[RAG] Chunk processing terminated for ${chunkMsg.id}`)
        }

        this.taskQueue.addTask(chunkTask)
      }
    } catch (error) {
      console.error(`[RAG] Error in processFileAsync:`, error)
      await this.handleFileProcessingError(fileMessage.id, (error as Error).message)
    }
  }

  private async processChunkTask(
    chunkMsg: KnowledgeChunkMessage,
    signal: AbortSignal
  ): Promise<void> {
    try {
      const vectors = await this.embeddingPort.getEmbeddings(
        this.config.embedding.providerId,
        this.config.embedding.modelId,
        [chunkMsg.content],
        signal,
        { inputType: 'document', dimensions: this.config.dimensions }
      )

      if (!vectors || vectors.length === 0) {
        throw new Error('Failed to generate embeddings')
      }

      if (signal.aborted) {
        throw new DOMException('Aborted', 'AbortError')
      }

      await this.enqueueFileTask(chunkMsg.fileId, async () => {
        await this.database.updateChunkStatus(chunkMsg.id, 'completed')
        await this.database.insertVector({
          vector: vectors[0],
          fileId: chunkMsg.fileId,
          chunkId: chunkMsg.id
        })
      })
    } catch (error) {
      if (error instanceof DOMException && error.name === 'AbortError') {
        throw error
      }
      console.error(`[RAG] Error processing chunk ${chunkMsg.id}:`, error)
      throw error
    }
  }

  private async handleChunkCompletion(_chunkId: string, fileId: string): Promise<void> {
    const progress = this.fileProgressMap.get(fileId)
    if (!progress) {
      console.warn(`[RAG] No progress tracker found for file ${fileId}`)
      return
    }
    progress.completed++

    this.events.publishFileProgress(fileId, progress)

    if (progress.completed + progress.error === progress.total) {
      await this.onFileFinish(fileId, progress)
      this.fileProgressMap.delete(fileId)
    }
  }

  private async handleChunkError(
    chunkId: string,
    fileId: string,
    errorMessage: string
  ): Promise<void> {
    const progress = this.fileProgressMap.get(fileId)
    if (!progress) {
      console.warn(`[RAG] No progress tracker found for file ${fileId}`)
      return
    }

    await this.enqueueFileTask(fileId, async () =>
      this.database.updateChunkStatus(chunkId, 'error', errorMessage)
    )
    progress.error++

    this.events.publishFileProgress(fileId, progress)

    if (progress.completed + progress.error === progress.total) {
      await this.onFileFinish(fileId, progress)
      this.fileProgressMap.delete(fileId)
    }
  }

  private async onFileFinish(
    fileId: string,
    progress: { completed: number; error: number; total: number }
  ): Promise<void> {
    try {
      const fileMessage = await this.database.queryFile(fileId)
      if (fileMessage) {
        if (progress.error > 0) {
          fileMessage.status = 'error'
          logger.warn(
            `[RAG] File processing finished with ${progress.error}/${progress.total} failed chunks for ${fileId}`
          )
        } else {
          fileMessage.status = 'completed'
          logger.info(`[RAG] File processing completed for ${fileId}`)
        }
        await this.enqueueFileTask(fileId, async () => this.database.updateFile(fileMessage))
        this.events.publishFileUpdated(fileMessage)
      }
    } catch (error) {
      console.error(`[RAG] Error in onFileFinish for ${fileId}:`, error)
    }
  }

  private async handleFileProcessingError(fileId: string, errorMessage: string): Promise<void> {
    try {
      const fileMessage = await this.database.queryFile(fileId)
      if (fileMessage) {
        fileMessage.status = 'error'
        if (fileMessage.metadata) {
          fileMessage.metadata.errorReason = errorMessage
        }
        await this.enqueueFileTask(fileId, async () => this.database.updateFile(fileMessage))
        this.events.publishFileUpdated(fileMessage)
      }
    } catch (error) {
      console.error(`[RAG] Error handling file processing error for ${fileId}:`, error)
    }
  }

  async deleteFile(fileId: string): Promise<void> {
    try {
      this.taskQueue.cancelTasksByFile(fileId)

      this.fileProgressMap.delete(fileId)

      await this.enqueueFileTask(fileId, async () => this.database.deleteFile(fileId))
    } catch (err) {
      console.error(
        `[RAG] Failed to delete file ${fileId} in knowledge base ${this.config.id}:`,
        err
      )
      throw err
    }
  }

  async similarityQuery(key: string): Promise<QueryResult[]> {
    try {
      const embedding = await this.embeddingPort.getEmbeddings(
        this.config.embedding.providerId,
        this.config.embedding.modelId,
        [sanitizeText(key)],
        undefined,
        { inputType: 'query', dimensions: this.config.dimensions }
      )

      const queryResults = await this.database.similarityQuery(embedding[0], {
        topK: this.config.fragmentsNumber,
        metric: getMetric(this.config.normalized)
      })
      queryResults.forEach((res) => {
        res.distance = normalizeDistance(res.distance, getMetric(this.config.normalized))
      })
      return queryResults
    } catch (error) {
      console.error(`[RAG] Error during similarity query:`, error)
      throw error
    }
  }
  async reAddFile(fileId: string): Promise<KnowledgeFileResult> {
    const file = await this.queryFile(fileId)
    if (file == null) {
      throw new Error('文件不存在，请重新打开知识库后再试')
    }
    await this.enqueueFileTask(fileId, async () => this.database.deleteChunksByFile(fileId))
    await this.enqueueFileTask(fileId, async () => this.database.deleteVectorsByFile(fileId))
    return this.addFile(file.path, fileId)
  }

  async queryFile(fileId: string): Promise<KnowledgeFileMessage | null> {
    try {
      return await this.database.queryFile(fileId)
    } catch (err) {
      console.error(
        `[RAG] Failed to query file ${fileId} in knowledge base ${this.config.id}:`,
        err
      )
      throw err
    }
  }
  async listFiles(): Promise<KnowledgeFileMessage[]> {
    try {
      return await this.database.listFiles()
    } catch (err) {
      console.error(`[RAG] Failed to list files in knowledge base ${this.config.id}:`, err)
      throw err
    }
  }

  async pauseAllRunningTasks(): Promise<void> {
    this.taskQueue.cancelTasksByKnowledgeBase(this.config.id)
    this.fileProgressMap.clear()
    await this.database.pauseAllRunningTasks()
  }
  async resumeAllPausedTasks(): Promise<void> {
    const pausedChunkMessages = await this.database.queryChunks({ status: 'paused' })
    const fileIdCountMap = new Map<string, number>()
    pausedChunkMessages.forEach((chunk) => {
      const count = fileIdCountMap.get(chunk.fileId) || 0
      fileIdCountMap.set(chunk.fileId, count + 1)
    })
    fileIdCountMap.forEach((count, fileId) => {
      this.fileProgressMap.set(fileId, {
        completed: 0,
        error: 0,
        total: count
      })
    })
    await this.database.resumeAllPausedTasks()
    for (const chunkMessage of pausedChunkMessages) {
      const chunkTask = {
        id: `chunk_${chunkMessage.id}`,
        payload: {
          knowledgeBaseId: this.config.id,
          fileId: chunkMessage.fileId,
          chunkId: chunkMessage.id,
          taskType: 'chunk_processing',
          metadata: {
            content: chunkMessage.content,
            chunkIndex: chunkMessage.chunkIndex
          }
        },
        run: async ({ signal }) => this.processChunkTask(chunkMessage, signal),
        onSuccess: () => this.handleChunkCompletion(chunkMessage.id, chunkMessage.fileId),
        onError: (error: Error) =>
          this.handleChunkError(chunkMessage.id, chunkMessage.fileId, error.message),
        onTerminate: () => logger.info(`[RAG] Chunk processing terminated for ${chunkMessage.id}`)
      }
      this.taskQueue.addTask(chunkTask)
    }
  }

  async destroy(): Promise<void> {
    try {
      this.taskQueue.cancelTasksByKnowledgeBase(this.config.id)
      this.fileProgressMap.clear()
      await Promise.allSettled(this.fileQueueMap.values())
      await this.database.destroy()
    } catch (err) {
      console.error(`[RAG] Error destroying knowledge base ${this.config.id}:`, err)
    }
  }

  async close(): Promise<void> {
    try {
      this.taskQueue.cancelTasksByKnowledgeBase(this.config.id)
      this.fileProgressMap.clear()
      await this.pauseAllRunningTasks()
      await Promise.allSettled(this.fileQueueMap.values())
      await this.database.close()
    } catch (err) {
      console.error(`[RAG] Error closing knowledge base ${this.config.id}:`, err)
    }
  }
}

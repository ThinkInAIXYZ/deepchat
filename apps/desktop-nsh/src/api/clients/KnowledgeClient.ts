import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/knowledge.events'
import * as routes from '@shared/contracts/routes/knowledge.routes'

import type {
  FileValidationResult,
  KnowledgeFileMessage,
  KnowledgeFileResult,
  QueryResult
} from '@shared/types/knowledge'
import { getDeepchatBridge } from './core'

export function createKnowledgeClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function isSupported(): Promise<boolean> {
    const result = await bridge.invoke(routes.knowledgeIsSupportedRoute.name, {})
    return result.supported
  }

  async function getSupportedLanguages(): Promise<string[]> {
    const result = await bridge.invoke(routes.knowledgeGetSupportedLanguagesRoute.name, {})
    return result.languages
  }

  async function getSeparatorsForLanguage(language: string): Promise<string[]> {
    const result = await bridge.invoke(routes.knowledgeGetSeparatorsForLanguageRoute.name, {
      language
    })
    return result.separators
  }

  async function getSupportedFileExtensions(): Promise<string[]> {
    const result = await bridge.invoke(routes.knowledgeGetSupportedFileExtensionsRoute.name, {})
    return result.extensions
  }

  async function listFiles(knowledgeBaseId: string): Promise<KnowledgeFileMessage[]> {
    const result = await bridge.invoke(routes.knowledgeListFilesRoute.name, { knowledgeBaseId })
    return result.files as KnowledgeFileMessage[]
  }

  async function similarityQuery(knowledgeBaseId: string, query: string): Promise<QueryResult[]> {
    const result = await bridge.invoke(routes.knowledgeSimilarityQueryRoute.name, {
      knowledgeBaseId,
      query
    })
    return result.results as QueryResult[]
  }

  async function validateFile(filePath: string): Promise<FileValidationResult> {
    const result = await bridge.invoke(routes.knowledgeValidateFileRoute.name, { filePath })
    return result.result as FileValidationResult
  }

  async function addFile(knowledgeBaseId: string, filePath: string): Promise<KnowledgeFileResult> {
    const result = await bridge.invoke(routes.knowledgeAddFileRoute.name, {
      knowledgeBaseId,
      filePath
    })
    return result.result as KnowledgeFileResult
  }

  async function deleteFile(knowledgeBaseId: string, fileId: string): Promise<boolean> {
    const result = await bridge.invoke(routes.knowledgeDeleteFileRoute.name, {
      knowledgeBaseId,
      fileId
    })
    return result.deleted
  }

  async function reAddFile(knowledgeBaseId: string, fileId: string): Promise<KnowledgeFileResult> {
    const result = await bridge.invoke(routes.knowledgeReAddFileRoute.name, {
      knowledgeBaseId,
      fileId
    })
    return result.result as KnowledgeFileResult
  }

  async function pauseAllRunningTasks(knowledgeBaseId: string): Promise<boolean> {
    const result = await bridge.invoke(routes.knowledgePauseAllRunningTasksRoute.name, {
      knowledgeBaseId
    })
    return result.paused
  }

  async function resumeAllPausedTasks(knowledgeBaseId: string): Promise<boolean> {
    const result = await bridge.invoke(routes.knowledgeResumeAllPausedTasksRoute.name, {
      knowledgeBaseId
    })
    return result.resumed
  }

  function onChanged(listener: (event: { knowledgeBaseId?: string }) => void): () => void {
    return bridge.on(events.knowledgeChangedEvent.name, listener)
  }

  function onFileUpdated(
    listener: (file: KnowledgeFileMessage & { knowledgeBaseId?: string }) => void
  ): () => void {
    return bridge.on(events.knowledgeFileUpdatedEvent.name, (payload) => {
      listener(payload)
    })
  }

  function onFileProgress(
    listener: (progress: {
      knowledgeBaseId?: string
      fileId: string
      completed: number
      error: number
      total: number
    }) => void
  ): () => void {
    return bridge.on(events.knowledgeFileProgressEvent.name, listener)
  }

  return {
    isSupported,
    getSupportedLanguages,
    getSeparatorsForLanguage,
    getSupportedFileExtensions,
    listFiles,
    similarityQuery,
    validateFile,
    addFile,
    deleteFile,
    reAddFile,
    pauseAllRunningTasks,
    resumeAllPausedTasks,
    onChanged,
    onFileUpdated,
    onFileProgress
  }
}

export type KnowledgeClient = ReturnType<typeof createKnowledgeClient>

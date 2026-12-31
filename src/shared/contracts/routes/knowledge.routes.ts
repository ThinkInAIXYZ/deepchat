import { defineRouteContract, type } from '../common'
import type {
  KnowledgeFileMessage,
  KnowledgeFileResult,
  KnowledgeFileValidationResult,
  KnowledgeQueryResult
} from '../domainSchemas'

export const knowledgeIsSupportedRoute = defineRouteContract({
  name: 'knowledge.isSupported',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ supported: boolean }>()
})

export const knowledgeGetSupportedLanguagesRoute = defineRouteContract({
  name: 'knowledge.getSupportedLanguages',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ languages: string[] }>()
})

export const knowledgeGetSeparatorsForLanguageRoute = defineRouteContract({
  name: 'knowledge.getSeparatorsForLanguage',
  input: type<{ language: string }>(),
  output: type<{ separators: string[] }>()
})

export const knowledgeGetSupportedFileExtensionsRoute = defineRouteContract({
  name: 'knowledge.getSupportedFileExtensions',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ extensions: string[] }>()
})

export const knowledgeListFilesRoute = defineRouteContract({
  name: 'knowledge.listFiles',
  input: type<{ knowledgeBaseId: string }>(),
  output: type<{ files: KnowledgeFileMessage[] }>()
})

export const knowledgeSimilarityQueryRoute = defineRouteContract({
  name: 'knowledge.similarityQuery',
  input: type<{ knowledgeBaseId: string; query: string }>(),
  output: type<{ results: KnowledgeQueryResult[] }>()
})

export const knowledgeValidateFileRoute = defineRouteContract({
  name: 'knowledge.validateFile',
  input: type<{ filePath: string }>(),
  output: type<{ result: KnowledgeFileValidationResult }>()
})

export const knowledgeAddFileRoute = defineRouteContract({
  name: 'knowledge.addFile',
  input: type<{ knowledgeBaseId: string; filePath: string }>(),
  output: type<{ result: KnowledgeFileResult }>()
})

export const knowledgeDeleteFileRoute = defineRouteContract({
  name: 'knowledge.deleteFile',
  input: type<{ knowledgeBaseId: string; fileId: string }>(),
  output: type<{ deleted: boolean }>()
})

export const knowledgeReAddFileRoute = defineRouteContract({
  name: 'knowledge.reAddFile',
  input: type<{ knowledgeBaseId: string; fileId: string }>(),
  output: type<{ result: KnowledgeFileResult }>()
})

export const knowledgePauseAllRunningTasksRoute = defineRouteContract({
  name: 'knowledge.pauseAllRunningTasks',
  input: type<{ knowledgeBaseId: string }>(),
  output: type<{ paused: boolean }>()
})

export const knowledgeResumeAllPausedTasksRoute = defineRouteContract({
  name: 'knowledge.resumeAllPausedTasks',
  input: type<{ knowledgeBaseId: string }>(),
  output: type<{ resumed: boolean }>()
})

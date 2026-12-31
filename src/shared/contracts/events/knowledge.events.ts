import { type TimestampMs, defineEventContract, type } from '../common'
import type { KnowledgeFileMessage, KnowledgeFileProgress } from '../domainSchemas'

export const knowledgeFileUpdatedEvent = defineEventContract({
  name: 'knowledge.file.updated',
  payload: type<KnowledgeFileMessage & { knowledgeBaseId?: string; version: TimestampMs }>()
})

export const knowledgeFileProgressEvent = defineEventContract({
  name: 'knowledge.file.progress',
  payload: type<KnowledgeFileProgress & { knowledgeBaseId?: string; version: TimestampMs }>()
})

export const knowledgeChangedEvent = defineEventContract({
  name: 'knowledge.changed',
  payload: type<{ knowledgeBaseId?: string }>()
})

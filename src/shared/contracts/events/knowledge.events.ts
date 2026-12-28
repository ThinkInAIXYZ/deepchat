import { z } from 'zod'
import { TimestampMsSchema, defineEventContract } from '../common'
import { KnowledgeFileMessageSchema, KnowledgeFileProgressSchema } from '../domainSchemas'

export const knowledgeFileUpdatedEvent = defineEventContract({
  name: 'knowledge.file.updated',
  payload: KnowledgeFileMessageSchema.extend({
    knowledgeBaseId: z.string().optional(),
    version: TimestampMsSchema
  })
})

export const knowledgeFileProgressEvent = defineEventContract({
  name: 'knowledge.file.progress',
  payload: KnowledgeFileProgressSchema.extend({
    knowledgeBaseId: z.string().optional(),
    version: TimestampMsSchema
  })
})

export const knowledgeChangedEvent = defineEventContract({
  name: 'knowledge.changed',
  payload: z.object({ knowledgeBaseId: z.string().optional() })
})

import { defineEventContract, type } from '../common'

export const providersOllamaPullProgressEvent = defineEventContract({
  name: 'providers.ollama.pull.progress',
  payload: type<{
    eventId: string
    providerId: string
    modelName: string
    completed?: number
    total?: number
    status?: string
    version: number
  }>()
})

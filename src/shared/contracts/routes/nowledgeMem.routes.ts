import { defineRouteContract, type } from '../common'

export type NowledgeMemConfig = {
  baseUrl: string
  apiKey?: string
  timeout: number
}

export type NowledgeMemConfigPatch = Partial<NowledgeMemConfig>

export type NowledgeMemConnectionResult = {
  success: boolean
  message?: string
  error?: string
}

export const nowledgeMemGetConfigRoute = defineRouteContract({
  name: 'nowledgeMem.getConfig',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ config: NowledgeMemConfig }>()
})

export const nowledgeMemUpdateConfigRoute = defineRouteContract({
  name: 'nowledgeMem.updateConfig',
  input: type<{ config: NowledgeMemConfigPatch }>(),
  output: type<{ config: NowledgeMemConfig }>()
})

export const nowledgeMemTestConnectionRoute = defineRouteContract({
  name: 'nowledgeMem.testConnection',
  acceptsEmptyInput: true,
  input: type<{ config?: NowledgeMemConfig }>(),
  output: type<{ result: NowledgeMemConnectionResult }>()
})

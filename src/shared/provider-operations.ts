import type { LLM_PROVIDER } from './types/provider'

export interface ProviderUpdateOperation {
  providerId: string
  updates: Partial<LLM_PROVIDER>
  requiresRebuild: boolean
}

export interface ProviderChange {
  operation: 'add' | 'remove' | 'update' | 'reorder'
  providerId: string
  requiresRebuild: boolean
  updates?: Partial<LLM_PROVIDER>
  provider?: LLM_PROVIDER
}

export const REBUILD_REQUIRED_FIELDS = [
  'enable',
  'apiKey',
  'apiType',
  'copilotClientId',
  'baseUrl',
  'oauthToken',
  'accessKeyId',
  'secretAccessKey',
  'region',
  'azureResourceName',
  'azureApiVersion',
  'projectId',
  'location',
  'accountPrivateKey',
  'accountClientEmail',
  'apiVersion',
  'endpointMode'
] as const

export function checkRequiresRebuild(updates: Partial<LLM_PROVIDER>): boolean {
  return REBUILD_REQUIRED_FIELDS.some((field) => field in updates)
}

export interface ProviderBatchUpdate {
  changes: ProviderChange[]
  providers: LLM_PROVIDER[]
}

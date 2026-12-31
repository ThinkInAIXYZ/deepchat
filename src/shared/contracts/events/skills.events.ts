import type { SkillMetadata } from '@shared/types/skill'
import { type EntityId, defineEventContract, type } from '../common'

export const skillsCatalogChangedEvent = defineEventContract({
  name: 'skills.catalog.changed',
  payload: type<{
    reason:
      | 'discovered'
      | 'installed'
      | 'uninstalled'
      | 'metadata-updated'
      | 'assignments-updated'
      | 'git-installed'
      | 'sync-imported'
      | 'sync-directory-updated'
    name?: string
    agentIds?: EntityId[]
    skill?: SkillMetadata
    skills?: SkillMetadata[]
    extensionChanged?: boolean
    version: number
  }>()
})

export const skillsSessionChangedEvent = defineEventContract({
  name: 'skills.session.changed',
  payload: type<{
    conversationId: EntityId
    skills: string[]
    change: 'activated' | 'deactivated'
    version: number
  }>()
})

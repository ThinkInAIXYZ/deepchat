import type { CanonicalSkill, ConflictStrategy, ExternalSkillInfo } from '@shared/types/skillSync'

export interface ParsedExternalSkill {
  info: ExternalSkillInfo
  skill: CanonicalSkill
  rawContent: string
}

export interface ImportItem {
  source: ExternalSkillInfo
  skill: CanonicalSkill
  hasConflict: boolean
  strategy?: ConflictStrategy
  targetName: string
}

export interface ExportItem {
  skillName: string
  skill: CanonicalSkill
  targetToolId: string
  targetPath: string
  hasConflict: boolean
  strategy?: ConflictStrategy
}

export interface SyncContext {
  projectRoot?: string
  cwd?: string
}

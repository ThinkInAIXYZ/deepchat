import type {
  GitSkillRepoScanResult,
  SkillExtensionConfig,
  SkillFolderNode,
  SkillSyncDirectoryExportPreview,
  SkillSyncDirectoryImportPreview,
  SkillSyncDirectoryResult,
  SkillInstallOptions,
  SkillInstallResult,
  SkillMetadata,
  SkillScriptDescriptor
} from '@shared/types/skill'
import type {
  SkillDeleteResult,
  SkillSyncDirectoryConfig,
  UnifiedSkillItem
} from '@shared/types/skillManagement'
import type {
  AgentSkillImportPreview,
  AgentSkillImportResult,
  AgentSkillImportSourceInfo
} from '@shared/types/agentSkillImport'
import { type EntityId, defineRouteContract, type, type RouteContractOutput } from '../common'

export const PUBLIC_SKILL_LIST_MAX_ITEMS = 512

export type PublicSkillAgentId = string

export type PublicSkillName = string

export type PublicSkill = {
  agentId: PublicSkillAgentId
  name: PublicSkillName
  description: string
  category: string | null
  platforms: string[]
  allowedTools: string[]
  sourceType:
    | 'builtin'
    | 'created'
    | 'folder-install'
    | 'zip-install'
    | 'url-install'
    | 'git-install'
    | 'adopted'
    | 'imported'
    | 'project'
  enabled: boolean
  mutable: boolean
  managedBy: 'deepchat' | 'plugin' | 'user'
  metadataTruncated: boolean
}

type PublicSkillAgentScope = { agentId: PublicSkillAgentId }

type PublicSkillAgentScopeInput = { agentId?: PublicSkillAgentId }

export const skillsListPublicRoute = defineRouteContract({
  name: 'skills.listPublic',
  acceptsEmptyInput: true,
  input: type<PublicSkillAgentScopeInput>(),
  output: type<{ skills: PublicSkill[]; truncated: boolean }>()
})

export const skillsInstallPublicUrlRoute = defineRouteContract({
  name: 'skills.installPublicUrl',
  input: type<PublicSkillAgentScopeInput & { url: string; overwrite?: boolean }>(),
  output: type<{
    agentId: PublicSkillAgentId
    name: PublicSkillName
    installed: true
  }>()
})

export const skillsInstallUploadRoute = defineRouteContract({
  name: 'skills.installUpload',
  input: type<PublicSkillAgentScopeInput & { filename: string; overwrite?: boolean }>(),
  output: type<RouteContractOutput<typeof skillsInstallPublicUrlRoute>>()
})

export const skillsSetPublicStatusRoute = defineRouteContract({
  name: 'skills.setPublicStatus',
  input: type<PublicSkillAgentScopeInput & { name: PublicSkillName; enabled: boolean }>(),
  output: type<{
    agentId: PublicSkillAgentId
    name: PublicSkillName
    enabled: boolean
  }>()
})

export const skillsUninstallPublicRoute = defineRouteContract({
  name: 'skills.uninstallPublic',
  input: type<PublicSkillAgentScopeInput & { name: PublicSkillName }>(),
  output: type<{
    agentId: PublicSkillAgentId
    name: PublicSkillName
    removed: true
  }>()
})

type SkillInstallConflictStrategy = 'rename' | 'overwrite' | 'skip'

type SkillSyncDirectoryConfigContract = SkillSyncDirectoryConfig | null

type AgentSkillImportSource = { kind: 'external'; toolId: string }

type AgentSkillImportConflictStrategy = 'skip' | 'rename' | 'overwrite'

type AgentSkillImportSelections = Array<{
  skillName: string
  strategy: AgentSkillImportConflictStrategy
  acknowledgedAgentIds?: EntityId[]
}>

type AgentSkillScope = { agentId: EntityId }

export const skillsListMetadataRoute = defineRouteContract({
  name: 'skills.listMetadata',
  input: type<AgentSkillScope>(),
  output: type<{ skills: SkillMetadata[] }>()
})

export const skillsListCatalogRoute = defineRouteContract({
  name: 'skills.listCatalog',
  input: type<AgentSkillScope & { workspacePath?: string }>(),
  output: type<{ skills: UnifiedSkillItem[] }>()
})

export const skillsListAllRoute = defineRouteContract({
  name: 'skills.listAll',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ skills: UnifiedSkillItem[] }>()
})

type SkillDraftScope = { sessionId: EntityId; draftId: string }

export const skillsReviewDraftRoute = defineRouteContract({
  name: 'skills.reviewDraft',
  input: type<
    | (SkillDraftScope & { action: 'view' })
    | (SkillDraftScope & { action: 'install' | 'discard'; revision: number })
  >(),
  output: type<
    | {
        status: 'pending'
        name: PublicSkillName
        revision: number
        files: Record<string, string>
      }
    | { status: 'installed'; name: PublicSkillName }
    | {
        status: 'discarded' | 'unavailable' | 'changed' | 'conflict'
      }
  >()
})

export const skillsSetAssignmentsRoute = defineRouteContract({
  name: 'skills.setAssignments',
  input: type<AgentSkillScope & { skillNames: PublicSkillName[] }>(),
  output: type<{ skillNames: PublicSkillName[] }>()
})

export const skillsDeleteRoute = defineRouteContract({
  name: 'skills.delete',
  input: type<{ name: PublicSkillName; acknowledgedAgentIds: PublicSkillAgentId[] }>(),
  output: type<{ result: SkillDeleteResult }>()
})

export const skillsSetDisabledRoute = defineRouteContract({
  name: 'skills.setDisabled',
  input: type<AgentSkillScope & { name: string; disabled: boolean }>(),
  output: type<{ saved: true }>()
})

export const skillsGetDirectoryRoute = defineRouteContract({
  name: 'skills.getDirectory',
  input: type<AgentSkillScope>(),
  output: type<{ path: string }>()
})

type SkillInstallResultPayload = { result: SkillInstallResult }

export const skillsInstallFromFolderRoute = defineRouteContract({
  name: 'skills.installFromFolder',
  input: type<
    AgentSkillScope & {
      folderPath: string
      options?: SkillInstallOptions
      assignToAgent?: boolean
    }
  >(),
  output: type<SkillInstallResultPayload>()
})

export const skillsInstallFromZipRoute = defineRouteContract({
  name: 'skills.installFromZip',
  input: type<
    AgentSkillScope & {
      zipPath: string
      options?: SkillInstallOptions
      assignToAgent?: boolean
    }
  >(),
  output: type<SkillInstallResultPayload>()
})

export const skillsInstallFromUrlRoute = defineRouteContract({
  name: 'skills.installFromUrl',
  input: type<
    AgentSkillScope & {
      url: string
      options?: SkillInstallOptions
      assignToAgent?: boolean
    }
  >(),
  output: type<SkillInstallResultPayload>()
})

export const skillsScanGitRepoRoute = defineRouteContract({
  name: 'skills.scanGitRepo',
  input: type<AgentSkillScope & { repoUrl: string }>(),
  output: type<{ result: GitSkillRepoScanResult }>()
})

export const skillsInstallFromGitRoute = defineRouteContract({
  name: 'skills.installFromGit',
  input: type<
    AgentSkillScope & {
      repoUrl: string
      skillNames: string[]
      strategy?: SkillInstallConflictStrategy
      assignToAgent?: boolean
    }
  >(),
  output: type<{ results: SkillInstallResult[] }>()
})

export const skillsGetSyncConfigRoute = defineRouteContract({
  name: 'skills.getSyncConfig',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ config: SkillSyncDirectoryConfigContract }>()
})

export const skillsSetSyncDirectoryRoute = defineRouteContract({
  name: 'skills.setSyncDirectory',
  input: type<{ skillsDirectory: string }>(),
  output: type<{ config: SkillSyncDirectoryConfig }>()
})

export const skillsPreviewSyncDirectoryExportRoute = defineRouteContract({
  name: 'skills.previewSyncDirectoryExport',
  input: type<{ skillNames: string[]; includeDisabled?: boolean }>(),
  output: type<{ preview: SkillSyncDirectoryExportPreview }>()
})

export const skillsExecuteSyncDirectoryExportRoute = defineRouteContract({
  name: 'skills.executeSyncDirectoryExport',
  input: type<{ skillNames: string[]; includeDisabled?: boolean }>(),
  output: type<{ result: SkillSyncDirectoryResult }>()
})

export const skillsPreviewSyncDirectoryImportRoute = defineRouteContract({
  name: 'skills.previewSyncDirectoryImport',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ preview: SkillSyncDirectoryImportPreview }>()
})

export const skillsExecuteSyncDirectoryImportRoute = defineRouteContract({
  name: 'skills.executeSyncDirectoryImport',
  input: type<{ skillNames: string[]; strategy?: SkillInstallConflictStrategy }>(),
  output: type<{ result: SkillSyncDirectoryResult }>()
})

type NamedSkillScope = AgentSkillScope & { name: string }

export const skillsUninstallRoute = defineRouteContract({
  name: 'skills.uninstall',
  input: type<NamedSkillScope>(),
  output: type<SkillInstallResultPayload>()
})

export const skillsUpdateFileRoute = defineRouteContract({
  name: 'skills.updateFile',
  input: type<AgentSkillScope & { name: string; content: string }>(),
  output: type<SkillInstallResultPayload>()
})

export const skillsReadFileRoute = defineRouteContract({
  name: 'skills.readFile',
  input: type<AgentSkillScope & { name: string }>(),
  output: type<{ content: string }>()
})

export const skillsSaveWithExtensionRoute = defineRouteContract({
  name: 'skills.saveWithExtension',
  input: type<
    AgentSkillScope & {
      name: string
      content: string
      config: SkillExtensionConfig
    }
  >(),
  output: type<SkillInstallResultPayload>()
})

export const skillsGetFolderTreeRoute = defineRouteContract({
  name: 'skills.getFolderTree',
  input: type<NamedSkillScope>(),
  output: type<{ nodes: SkillFolderNode[] }>()
})

export const skillsOpenFolderRoute = defineRouteContract({
  name: 'skills.openFolder',
  input: type<AgentSkillScope>(),
  output: type<{ opened: true }>()
})

export const skillsGetExtensionRoute = defineRouteContract({
  name: 'skills.getExtension',
  input: type<NamedSkillScope>(),
  output: type<{ config: SkillExtensionConfig }>()
})

export const skillsSaveExtensionRoute = defineRouteContract({
  name: 'skills.saveExtension',
  input: type<AgentSkillScope & { name: string; config: SkillExtensionConfig }>(),
  output: type<{ saved: true }>()
})

export const skillsListScriptsRoute = defineRouteContract({
  name: 'skills.listScripts',
  input: type<NamedSkillScope>(),
  output: type<{ scripts: SkillScriptDescriptor[] }>()
})

export const skillsGetActiveRoute = defineRouteContract({
  name: 'skills.getActive',
  input: type<{ conversationId: EntityId }>(),
  output: type<{ skills: string[] }>()
})

export const skillsSetActiveRoute = defineRouteContract({
  name: 'skills.setActive',
  input: type<{
    conversationId: EntityId
    skillProjectDir?: string | null
    skills: string[]
  }>(),
  output: type<{ skills: string[] }>()
})

export const skillsRemoveActiveRoute = defineRouteContract({
  name: 'skills.removeActive',
  input: type<{
    conversationId: EntityId
    skillProjectDir?: string | null
    skill: string
  }>(),
  output: type<{ skills: string[] }>()
})

export const skillsListAgentImportSourcesRoute = defineRouteContract({
  name: 'skills.listAgentImportSources',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ sources: AgentSkillImportSourceInfo[] }>()
})

export const skillsPreviewAgentImportRoute = defineRouteContract({
  name: 'skills.previewAgentImport',
  input: type<{ source: AgentSkillImportSource; skillNames?: string[] }>(),
  output: type<{ preview: AgentSkillImportPreview }>()
})

export const skillsExecuteAgentImportRoute = defineRouteContract({
  name: 'skills.executeAgentImport',
  input: type<{ source: AgentSkillImportSource; items: AgentSkillImportSelections }>(),
  output: type<{ result: AgentSkillImportResult }>()
})

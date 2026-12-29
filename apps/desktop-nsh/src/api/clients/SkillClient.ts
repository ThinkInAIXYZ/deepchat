import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/skills.events'
import * as routes from '@shared/contracts/routes/skills.routes'
import type { DeepchatEventPayload } from '@shared/contracts/events'
import type { DeepchatRouteInput } from '@shared/contracts/routes'

import type {
  GitSkillInstallInput,
  SkillExtensionConfig,
  SkillInstallOptions,
  SkillSyncDirectoryExportInput,
  SkillSyncDirectoryImportInput
} from '@shared/types/skill'
import type {
  AgentSkillImportSelection,
  AgentSkillImportSource
} from '@shared/types/agentSkillImport'
import { getDeepchatBridge } from './core'

const BUILTIN_SKILL_AGENT_ID = 'deepchat'

export function createSkillClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getMetadataList(agentId: string = BUILTIN_SKILL_AGENT_ID) {
    const result = await bridge.invoke(routes.skillsListMetadataRoute.name, { agentId })
    return result.skills
  }

  async function getUnifiedSkillCatalog(
    agentId: string = BUILTIN_SKILL_AGENT_ID,
    workspacePath?: string
  ) {
    const result = await bridge.invoke(routes.skillsListCatalogRoute.name, {
      agentId,
      workspacePath
    })
    return result.skills
  }

  async function getAllSkills() {
    const result = await bridge.invoke(routes.skillsListAllRoute.name, {})
    return result.skills
  }

  function reviewDraft(input: DeepchatRouteInput<'skills.reviewDraft'>) {
    return bridge.invoke(routes.skillsReviewDraftRoute.name, input)
  }

  async function setSkillAssignments(agentId: string, skillNames: string[]) {
    const result = await bridge.invoke(routes.skillsSetAssignmentsRoute.name, {
      agentId,
      skillNames
    })
    return result.skillNames
  }

  async function deleteSkill(name: string, acknowledgedAgentIds: string[]) {
    const result = await bridge.invoke(
      routes.skillsDeleteRoute.name,
      routes.skillsDeleteRoute.input.parse({ name, acknowledgedAgentIds })
    )
    return result.result
  }

  async function getSkillsDir(agentId: string = BUILTIN_SKILL_AGENT_ID) {
    const result = await bridge.invoke(routes.skillsGetDirectoryRoute.name, { agentId })
    return result.path
  }

  async function installFromFolder(
    folderPath: string,
    options?: SkillInstallOptions,
    agentId?: string
  ) {
    const result = await bridge.invoke(routes.skillsInstallFromFolderRoute.name, {
      folderPath,
      options,
      agentId: agentId ?? BUILTIN_SKILL_AGENT_ID,
      assignToAgent: Boolean(agentId)
    })
    return result.result
  }

  async function installFromZip(zipPath: string, options?: SkillInstallOptions, agentId?: string) {
    const result = await bridge.invoke(routes.skillsInstallFromZipRoute.name, {
      zipPath,
      options,
      agentId: agentId ?? BUILTIN_SKILL_AGENT_ID,
      assignToAgent: Boolean(agentId)
    })
    return result.result
  }

  async function installFromUrl(url: string, options?: SkillInstallOptions, agentId?: string) {
    const result = await bridge.invoke(routes.skillsInstallFromUrlRoute.name, {
      url,
      options,
      agentId: agentId ?? BUILTIN_SKILL_AGENT_ID,
      assignToAgent: Boolean(agentId)
    })
    return result.result
  }

  async function scanGitSkillRepo(repoUrl: string, agentId: string = BUILTIN_SKILL_AGENT_ID) {
    const result = await bridge.invoke(routes.skillsScanGitRepoRoute.name, { repoUrl, agentId })
    return result.result
  }

  async function installFromGit(input: GitSkillInstallInput, agentId?: string) {
    const result = await bridge.invoke(routes.skillsInstallFromGitRoute.name, {
      ...input,
      agentId: agentId ?? BUILTIN_SKILL_AGENT_ID,
      assignToAgent: Boolean(agentId)
    })
    return result.results
  }

  async function getSkillsSyncConfig() {
    const result = await bridge.invoke(routes.skillsGetSyncConfigRoute.name, {})
    return result.config
  }

  async function setSkillsSyncDirectory(skillsDirectory: string) {
    const result = await bridge.invoke(routes.skillsSetSyncDirectoryRoute.name, { skillsDirectory })
    return result.config
  }

  async function previewSyncDirectoryExport(input: SkillSyncDirectoryExportInput) {
    const result = await bridge.invoke(routes.skillsPreviewSyncDirectoryExportRoute.name, input)
    return result.preview
  }

  async function executeSyncDirectoryExport(input: SkillSyncDirectoryExportInput) {
    const result = await bridge.invoke(routes.skillsExecuteSyncDirectoryExportRoute.name, input)
    return result.result
  }

  async function previewSyncDirectoryImport() {
    const result = await bridge.invoke(routes.skillsPreviewSyncDirectoryImportRoute.name, {})
    return result.preview
  }

  async function executeSyncDirectoryImport(input: SkillSyncDirectoryImportInput) {
    const result = await bridge.invoke(routes.skillsExecuteSyncDirectoryImportRoute.name, input)
    return result.result
  }

  async function listAgentImportSources() {
    const result = await bridge.invoke(routes.skillsListAgentImportSourcesRoute.name, {})
    return result.sources
  }

  async function previewAgentImport(input: {
    source: AgentSkillImportSource
    skillNames?: string[]
  }) {
    const result = await bridge.invoke(routes.skillsPreviewAgentImportRoute.name, input)
    return result.preview
  }

  async function executeAgentImport(input: {
    source: AgentSkillImportSource
    items: AgentSkillImportSelection[]
  }) {
    const result = await bridge.invoke(
      routes.skillsExecuteAgentImportRoute.name,
      routes.skillsExecuteAgentImportRoute.input.parse(input)
    )
    return result.result
  }

  async function uninstallSkill(name: string, agentId: string = BUILTIN_SKILL_AGENT_ID) {
    const result = await bridge.invoke(routes.skillsUninstallRoute.name, { name, agentId })
    return result.result
  }

  async function readSkillFile(name: string, agentId: string = BUILTIN_SKILL_AGENT_ID) {
    const result = await bridge.invoke(routes.skillsReadFileRoute.name, { name, agentId })
    return result.content
  }

  async function updateSkillFile(
    name: string,
    content: string,
    agentId: string = BUILTIN_SKILL_AGENT_ID
  ) {
    const result = await bridge.invoke(routes.skillsUpdateFileRoute.name, {
      name,
      content,
      agentId
    })
    return result.result
  }

  async function saveSkillWithExtension(
    name: string,
    content: string,
    config: SkillExtensionConfig,
    agentId: string = BUILTIN_SKILL_AGENT_ID
  ) {
    const result = await bridge.invoke(routes.skillsSaveWithExtensionRoute.name, {
      name,
      content,
      config,
      agentId
    })
    return result.result
  }

  async function getSkillFolderTree(name: string, agentId: string = BUILTIN_SKILL_AGENT_ID) {
    const result = await bridge.invoke(routes.skillsGetFolderTreeRoute.name, { name, agentId })
    return result.nodes
  }

  async function openSkillsFolder(agentId: string = BUILTIN_SKILL_AGENT_ID) {
    await bridge.invoke(routes.skillsOpenFolderRoute.name, { agentId })
  }

  async function getSkillExtension(name: string, agentId: string = BUILTIN_SKILL_AGENT_ID) {
    const result = await bridge.invoke(routes.skillsGetExtensionRoute.name, { name, agentId })
    return result.config
  }

  async function saveSkillExtension(
    name: string,
    config: SkillExtensionConfig,
    agentId: string = BUILTIN_SKILL_AGENT_ID
  ) {
    await bridge.invoke(routes.skillsSaveExtensionRoute.name, { name, config, agentId })
  }

  async function setSkillDisabled(
    name: string,
    disabled: boolean,
    agentId: string = BUILTIN_SKILL_AGENT_ID
  ) {
    await bridge.invoke(routes.skillsSetDisabledRoute.name, { name, disabled, agentId })
  }

  async function setSkillAssigned(
    name: string,
    assigned: boolean,
    agentId: string = BUILTIN_SKILL_AGENT_ID
  ) {
    await setSkillDisabled(name, !assigned, agentId)
  }

  async function listSkillScripts(name: string, agentId: string = BUILTIN_SKILL_AGENT_ID) {
    const result = await bridge.invoke(routes.skillsListScriptsRoute.name, { name, agentId })
    return result.scripts
  }

  async function getActiveSkills(conversationId: string) {
    const result = await bridge.invoke(routes.skillsGetActiveRoute.name, { conversationId })
    return result.skills
  }

  async function setActiveSkills(
    conversationId: string,
    skills: string[],
    skillProjectDir: string | null
  ) {
    const result = await bridge.invoke(routes.skillsSetActiveRoute.name, {
      conversationId,
      skillProjectDir,
      skills
    })
    return result.skills
  }

  async function removeActiveSkill(
    conversationId: string,
    skill: string,
    skillProjectDir: string | null
  ) {
    const result = await bridge.invoke(routes.skillsRemoveActiveRoute.name, {
      conversationId,
      skillProjectDir,
      skill
    })
    return result.skills
  }

  function onCatalogChanged(
    listener: (payload: DeepchatEventPayload<typeof events.skillsCatalogChangedEvent.name>) => void
  ) {
    return bridge.on(events.skillsCatalogChangedEvent.name, listener)
  }

  function onSessionChanged(
    listener: (payload: {
      conversationId: string
      skills: string[]
      change: 'activated' | 'deactivated'
      version: number
    }) => void
  ) {
    return bridge.on(events.skillsSessionChangedEvent.name, listener)
  }

  return {
    getMetadataList,
    getUnifiedSkillCatalog,
    getAllSkills,
    reviewDraft,
    setSkillAssignments,
    deleteSkill,
    getSkillsDir,
    installFromFolder,
    installFromZip,
    installFromUrl,
    scanGitSkillRepo,
    installFromGit,
    getSkillsSyncConfig,
    setSkillsSyncDirectory,
    previewSyncDirectoryExport,
    executeSyncDirectoryExport,
    previewSyncDirectoryImport,
    executeSyncDirectoryImport,
    listAgentImportSources,
    previewAgentImport,
    executeAgentImport,
    uninstallSkill,
    readSkillFile,
    updateSkillFile,
    saveSkillWithExtension,
    getSkillFolderTree,
    openSkillsFolder,
    getSkillExtension,
    saveSkillExtension,
    setSkillAssigned,
    setSkillDisabled,
    listSkillScripts,
    getActiveSkills,
    setActiveSkills,
    removeActiveSkill,
    onCatalogChanged,
    onSessionChanged
  }
}

export type SkillClient = ReturnType<typeof createSkillClient>

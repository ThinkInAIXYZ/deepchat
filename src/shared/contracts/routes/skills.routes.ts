import { z } from 'zod'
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
import { EntityIdSchema, defineRouteContract } from '../common'

export const PUBLIC_SKILL_LIST_MAX_ITEMS = 512

export const PublicSkillAgentIdSchema = z
  .string()
  .trim()
  .min(1)
  .max(255)
  .regex(/^[A-Za-z0-9][A-Za-z0-9._-]*$/)
  .refine((value) => !value.includes('..'), { message: 'Agent ID must not contain ..' })

export const PublicSkillNameSchema = z
  .string()
  .trim()
  .min(1)
  .max(255)
  .regex(/^[a-z0-9][a-z0-9._-]*$/)

export const PublicSkillSchema = z
  .object({
    agentId: PublicSkillAgentIdSchema,
    name: PublicSkillNameSchema,
    description: z.string().max(1024),
    category: z.string().max(128).nullable(),
    platforms: z.array(z.string().min(1).max(64)).max(32),
    allowedTools: z.array(z.string().min(1).max(128)).max(32),
    sourceType: z.enum([
      'builtin',
      'created',
      'folder-install',
      'zip-install',
      'url-install',
      'git-install',
      'adopted',
      'imported',
      'project'
    ]),
    enabled: z.boolean(),
    mutable: z.boolean(),
    managedBy: z.enum(['deepchat', 'plugin', 'user']),
    metadataTruncated: z.boolean()
  })
  .strict()

const PublicSkillAgentScopeSchema = z
  .object({
    agentId: PublicSkillAgentIdSchema.optional().default('deepchat')
  })
  .strict()

const PublicSkillArchiveFilenameSchema = z
  .string()
  .trim()
  .min(1)
  .max(255)
  .refine(
    (value) => value !== '.' && value !== '..' && !value.includes('/') && !value.includes('\\'),
    { message: 'Archive filename must be a basename' }
  )
  .refine(
    (value) =>
      !/[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/.test(value),
    { message: 'Archive filename contains unsafe display characters' }
  )

const PublicSkillUrlSchema = z
  .url()
  .max(8192)
  .superRefine((value, context) => {
    const url = new URL(value)
    if (url.protocol !== 'https:') {
      context.addIssue({ code: 'custom', message: 'Skill URL must use HTTPS' })
    }
    if (url.username || url.password || url.hash) {
      context.addIssue({
        code: 'custom',
        message: 'Skill URL must not contain credentials or a fragment'
      })
    }
  })

export const skillsListPublicRoute = defineRouteContract({
  name: 'skills.listPublic',
  input: PublicSkillAgentScopeSchema,
  output: z
    .object({
      skills: z.array(PublicSkillSchema).max(PUBLIC_SKILL_LIST_MAX_ITEMS),
      truncated: z.boolean()
    })
    .strict()
})

export const skillsInstallPublicUrlRoute = defineRouteContract({
  name: 'skills.installPublicUrl',
  input: PublicSkillAgentScopeSchema.extend({
    url: PublicSkillUrlSchema,
    overwrite: z.boolean().optional().default(false)
  }),
  output: z
    .object({
      agentId: PublicSkillAgentIdSchema,
      name: PublicSkillNameSchema,
      installed: z.literal(true)
    })
    .strict()
})

export const skillsInstallUploadRoute = defineRouteContract({
  name: 'skills.installUpload',
  input: PublicSkillAgentScopeSchema.extend({
    filename: PublicSkillArchiveFilenameSchema,
    overwrite: z.boolean().optional().default(false)
  }),
  output: skillsInstallPublicUrlRoute.output
})

export const skillsSetPublicStatusRoute = defineRouteContract({
  name: 'skills.setPublicStatus',
  input: PublicSkillAgentScopeSchema.extend({
    name: PublicSkillNameSchema,
    enabled: z.boolean()
  }),
  output: z
    .object({
      agentId: PublicSkillAgentIdSchema,
      name: PublicSkillNameSchema,
      enabled: z.boolean()
    })
    .strict()
})

export const skillsUninstallPublicRoute = defineRouteContract({
  name: 'skills.uninstallPublic',
  input: PublicSkillAgentScopeSchema.extend({ name: PublicSkillNameSchema }),
  output: z
    .object({
      agentId: PublicSkillAgentIdSchema,
      name: PublicSkillNameSchema,
      removed: z.literal(true)
    })
    .strict()
})

export type PublicSkill = z.infer<typeof PublicSkillSchema>

const SkillMetadataSchema = z.custom<SkillMetadata>()
const UnifiedSkillItemSchema = z.custom<UnifiedSkillItem>()
const SkillDeleteResultSchema = z.custom<SkillDeleteResult>()
const SkillInstallOptionsSchema = z.custom<SkillInstallOptions>().optional()
const SkillInstallResultSchema = z.custom<SkillInstallResult>()
const SkillInstallConflictStrategySchema = z.enum(['rename', 'overwrite', 'skip']).optional()
const GitSkillRepoScanResultSchema = z.custom<GitSkillRepoScanResult>()
const SkillSyncDirectoryConfigSchema = z.custom<SkillSyncDirectoryConfig>().nullable()
const SkillSyncDirectoryExportPreviewSchema = z.custom<SkillSyncDirectoryExportPreview>()
const SkillSyncDirectoryImportPreviewSchema = z.custom<SkillSyncDirectoryImportPreview>()
const SkillSyncDirectoryResultSchema = z.custom<SkillSyncDirectoryResult>()
const SkillFolderNodeSchema = z.custom<SkillFolderNode>()
const SkillExtensionConfigSchema = z.custom<SkillExtensionConfig>()
const SkillScriptDescriptorSchema = z.custom<SkillScriptDescriptor>()
const AgentSkillImportSourceSchema = z.object({
  kind: z.literal('external'),
  toolId: z.string().trim().min(1)
})
const AgentSkillImportSourceInfoSchema = z.custom<AgentSkillImportSourceInfo>()
const AgentSkillImportPreviewSchema = z.custom<AgentSkillImportPreview>()
const AgentSkillImportResultSchema = z.custom<AgentSkillImportResult>()
const AgentSkillImportConflictStrategySchema = z.enum(['skip', 'rename', 'overwrite'])
const AgentSkillImportNameSchema = z
  .string()
  .trim()
  .min(1)
  .regex(/^[a-z0-9][a-z0-9._-]*$/)
const AgentSkillImportSelectionsSchema = z
  .array(
    z.object({
      skillName: AgentSkillImportNameSchema,
      strategy: AgentSkillImportConflictStrategySchema,
      acknowledgedAgentIds: z.array(EntityIdSchema).optional()
    })
  )
  .min(1)
  .superRefine((items, context) => {
    const seen = new Set<string>()
    items.forEach((item, index) => {
      if (seen.has(item.skillName)) {
        context.addIssue({
          code: 'custom',
          message: `Duplicate Skill selection: ${item.skillName}`,
          path: [index, 'skillName']
        })
      }
      seen.add(item.skillName)
    })
  })
const AgentSkillScopeSchema = z.object({ agentId: EntityIdSchema })

export const skillsListMetadataRoute = defineRouteContract({
  name: 'skills.listMetadata',
  input: AgentSkillScopeSchema,
  output: z.object({
    skills: z.array(SkillMetadataSchema)
  })
})

export const skillsListCatalogRoute = defineRouteContract({
  name: 'skills.listCatalog',
  input: AgentSkillScopeSchema.extend({
    workspacePath: z
      .string()
      .trim()
      .min(1)
      .max(4096)
      .regex(/^(?:\/|[A-Za-z]:[\\/]|\\\\)/, 'Workspace path must be absolute')
      .refine((value) => !value.includes('\0'), 'Workspace path must not contain null bytes')
      .optional()
  }),
  output: z.object({
    skills: z.array(UnifiedSkillItemSchema)
  })
})

export const skillsListAllRoute = defineRouteContract({
  name: 'skills.listAll',
  input: z.object({}),
  output: z.object({
    skills: z.array(UnifiedSkillItemSchema)
  })
})

const SkillDraftScope = z.strictObject({ sessionId: EntityIdSchema, draftId: z.uuid() })
const SkillDraftRevision = z.number().int().positive()

export const skillsReviewDraftRoute = defineRouteContract({
  name: 'skills.reviewDraft',
  input: z.union([
    SkillDraftScope.extend({ action: z.literal('view') }),
    SkillDraftScope.extend({ action: z.enum(['install', 'discard']), revision: SkillDraftRevision })
  ]),
  output: z.discriminatedUnion('status', [
    z.object({
      status: z.literal('pending'),
      name: PublicSkillNameSchema,
      revision: SkillDraftRevision,
      files: z.record(z.string(), z.string())
    }),
    z.object({ status: z.literal('installed'), name: PublicSkillNameSchema }),
    z.object({ status: z.enum(['discarded', 'unavailable', 'changed', 'conflict']) })
  ])
})

export const skillsSetAssignmentsRoute = defineRouteContract({
  name: 'skills.setAssignments',
  input: AgentSkillScopeSchema.extend({
    skillNames: z.array(PublicSkillNameSchema).max(PUBLIC_SKILL_LIST_MAX_ITEMS)
  }),
  output: z.object({
    skillNames: z.array(PublicSkillNameSchema)
  })
})

export const skillsDeleteRoute = defineRouteContract({
  name: 'skills.delete',
  input: z.object({
    name: PublicSkillNameSchema,
    acknowledgedAgentIds: z.array(PublicSkillAgentIdSchema)
  }),
  output: z.object({ result: SkillDeleteResultSchema })
})

export const skillsSetDisabledRoute = defineRouteContract({
  name: 'skills.setDisabled',
  input: AgentSkillScopeSchema.extend({
    name: z.string().min(1),
    disabled: z.boolean()
  }),
  output: z.object({
    saved: z.literal(true)
  })
})

export const skillsGetDirectoryRoute = defineRouteContract({
  name: 'skills.getDirectory',
  input: AgentSkillScopeSchema,
  output: z.object({
    path: z.string()
  })
})

const skillInstallResultPayloadSchema = () => z.object({ result: SkillInstallResultSchema })

export const skillsInstallFromFolderRoute = defineRouteContract({
  name: 'skills.installFromFolder',
  input: AgentSkillScopeSchema.extend({
    folderPath: z.string(),
    options: SkillInstallOptionsSchema,
    assignToAgent: z.boolean().optional().default(true)
  }),
  output: skillInstallResultPayloadSchema()
})

export const skillsInstallFromZipRoute = defineRouteContract({
  name: 'skills.installFromZip',
  input: AgentSkillScopeSchema.extend({
    zipPath: z.string(),
    options: SkillInstallOptionsSchema,
    assignToAgent: z.boolean().optional().default(true)
  }),
  output: skillInstallResultPayloadSchema()
})

export const skillsInstallFromUrlRoute = defineRouteContract({
  name: 'skills.installFromUrl',
  input: AgentSkillScopeSchema.extend({
    url: z.string(),
    options: SkillInstallOptionsSchema,
    assignToAgent: z.boolean().optional().default(true)
  }),
  output: skillInstallResultPayloadSchema()
})

export const skillsScanGitRepoRoute = defineRouteContract({
  name: 'skills.scanGitRepo',
  input: AgentSkillScopeSchema.extend({
    repoUrl: z.string().min(1)
  }),
  output: z.object({
    result: GitSkillRepoScanResultSchema
  })
})

export const skillsInstallFromGitRoute = defineRouteContract({
  name: 'skills.installFromGit',
  input: AgentSkillScopeSchema.extend({
    repoUrl: z.string().min(1),
    skillNames: z.array(z.string().min(1)),
    strategy: SkillInstallConflictStrategySchema,
    assignToAgent: z.boolean().optional().default(true)
  }),
  output: z.object({
    results: z.array(SkillInstallResultSchema)
  })
})

export const skillsGetSyncConfigRoute = defineRouteContract({
  name: 'skills.getSyncConfig',
  input: z.object({}),
  output: z.object({
    config: SkillSyncDirectoryConfigSchema
  })
})

export const skillsSetSyncDirectoryRoute = defineRouteContract({
  name: 'skills.setSyncDirectory',
  input: z.object({
    skillsDirectory: z.string().trim().min(1)
  }),
  output: z.object({
    config: z.custom<SkillSyncDirectoryConfig>()
  })
})

export const skillsPreviewSyncDirectoryExportRoute = defineRouteContract({
  name: 'skills.previewSyncDirectoryExport',
  input: z.object({
    skillNames: z.array(z.string().min(1)),
    includeDisabled: z.boolean().optional()
  }),
  output: z.object({
    preview: SkillSyncDirectoryExportPreviewSchema
  })
})

export const skillsExecuteSyncDirectoryExportRoute = defineRouteContract({
  name: 'skills.executeSyncDirectoryExport',
  input: z.object({
    skillNames: z.array(z.string().min(1)),
    includeDisabled: z.boolean().optional()
  }),
  output: z.object({
    result: SkillSyncDirectoryResultSchema
  })
})

export const skillsPreviewSyncDirectoryImportRoute = defineRouteContract({
  name: 'skills.previewSyncDirectoryImport',
  input: z.object({}),
  output: z.object({
    preview: SkillSyncDirectoryImportPreviewSchema
  })
})

export const skillsExecuteSyncDirectoryImportRoute = defineRouteContract({
  name: 'skills.executeSyncDirectoryImport',
  input: z.object({
    skillNames: z.array(z.string().min(1)),
    strategy: SkillInstallConflictStrategySchema
  }),
  output: z.object({
    result: SkillSyncDirectoryResultSchema
  })
})

const namedSkillScopeSchema = () => AgentSkillScopeSchema.extend({ name: z.string() })

export const skillsUninstallRoute = defineRouteContract({
  name: 'skills.uninstall',
  input: namedSkillScopeSchema(),
  output: skillInstallResultPayloadSchema()
})

export const skillsUpdateFileRoute = defineRouteContract({
  name: 'skills.updateFile',
  input: AgentSkillScopeSchema.extend({
    name: z.string(),
    content: z.string()
  }),
  output: skillInstallResultPayloadSchema()
})

export const skillsReadFileRoute = defineRouteContract({
  name: 'skills.readFile',
  input: AgentSkillScopeSchema.extend({
    name: z.string().min(1)
  }),
  output: z.object({
    content: z.string()
  })
})

export const skillsSaveWithExtensionRoute = defineRouteContract({
  name: 'skills.saveWithExtension',
  input: AgentSkillScopeSchema.extend({
    name: z.string(),
    content: z.string(),
    config: SkillExtensionConfigSchema
  }),
  output: skillInstallResultPayloadSchema()
})

export const skillsGetFolderTreeRoute = defineRouteContract({
  name: 'skills.getFolderTree',
  input: namedSkillScopeSchema(),
  output: z.object({
    nodes: z.array(SkillFolderNodeSchema)
  })
})

export const skillsOpenFolderRoute = defineRouteContract({
  name: 'skills.openFolder',
  input: AgentSkillScopeSchema,
  output: z.object({
    opened: z.literal(true)
  })
})

export const skillsGetExtensionRoute = defineRouteContract({
  name: 'skills.getExtension',
  input: namedSkillScopeSchema(),
  output: z.object({
    config: SkillExtensionConfigSchema
  })
})

export const skillsSaveExtensionRoute = defineRouteContract({
  name: 'skills.saveExtension',
  input: AgentSkillScopeSchema.extend({
    name: z.string(),
    config: SkillExtensionConfigSchema
  }),
  output: z.object({
    saved: z.literal(true)
  })
})

export const skillsListScriptsRoute = defineRouteContract({
  name: 'skills.listScripts',
  input: namedSkillScopeSchema(),
  output: z.object({
    scripts: z.array(SkillScriptDescriptorSchema)
  })
})

export const skillsGetActiveRoute = defineRouteContract({
  name: 'skills.getActive',
  input: z.object({
    conversationId: EntityIdSchema
  }),
  output: z.object({
    skills: z.array(z.string())
  })
})

export const skillsSetActiveRoute = defineRouteContract({
  name: 'skills.setActive',
  input: z.object({
    conversationId: EntityIdSchema,
    skillProjectDir: z.string().nullable().optional(),
    skills: z.array(z.string())
  }),
  output: z.object({
    skills: z.array(z.string())
  })
})

export const skillsRemoveActiveRoute = defineRouteContract({
  name: 'skills.removeActive',
  input: z.object({
    conversationId: EntityIdSchema,
    skillProjectDir: z.string().nullable().optional(),
    skill: z.string().trim().min(1)
  }),
  output: z.object({
    skills: z.array(z.string())
  })
})

export const skillsListAgentImportSourcesRoute = defineRouteContract({
  name: 'skills.listAgentImportSources',
  input: z.object({}),
  output: z.object({
    sources: z.array(AgentSkillImportSourceInfoSchema)
  })
})

export const skillsPreviewAgentImportRoute = defineRouteContract({
  name: 'skills.previewAgentImport',
  input: z.object({
    source: AgentSkillImportSourceSchema,
    skillNames: z.array(AgentSkillImportNameSchema).optional()
  }),
  output: z.object({
    preview: AgentSkillImportPreviewSchema
  })
})

export const skillsExecuteAgentImportRoute = defineRouteContract({
  name: 'skills.executeAgentImport',
  input: z.object({
    source: AgentSkillImportSourceSchema,
    items: AgentSkillImportSelectionsSchema
  }),
  output: z.object({
    result: AgentSkillImportResultSchema
  })
})

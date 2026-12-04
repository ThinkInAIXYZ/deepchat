import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { UnifiedSkillItem } from '@shared/types/skillManagement'
import type { CanonicalSkill, ScanResult } from '@shared/types/skillSync'
import {
  AgentSkillImportService,
  type AgentSkillImportServiceDependencies
} from '@/skill/agentSkillImportService'
import { formatConverter } from '@/skill/sync/formatConverter'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('fs/promises')
vi.unmock('node:fs/promises')

const electronState = vi.hoisted(() => ({ tempPath: '/tmp' }))

vi.mock('electron', () => ({
  app: {
    getPath: vi.fn(() => electronState.tempPath)
  }
}))

const createExternalScan = (skills: ScanResult['skills']): ScanResult => ({
  toolId: 'codex',
  toolName: 'Codex',
  available: true,
  skillsDir: '/external/skills',
  skills
})

const createCanonicalSkill = (name: string, instructions = '# Instructions'): CanonicalSkill => ({
  name,
  description: `${name} description`,
  instructions
})

describe('AgentSkillImportService', () => {
  let tempRoot: string
  let allSkills: UnifiedSkillItem[]
  let scans: ScanResult[]
  let externalPreviews: Array<{ skill: CanonicalSkill; warnings: string[] }>
  let installImportedSkill: ReturnType<typeof vi.fn>
  let dependencies: AgentSkillImportServiceDependencies
  let service: AgentSkillImportService

  const addGlobalSkill = async (
    skill: CanonicalSkill,
    assignedAgentIds: string[] = [],
    instructions = skill.instructions
  ) => {
    const skillRoot = path.join(tempRoot, 'allSkills', skill.name)
    await mkdir(skillRoot, { recursive: true })
    await writeFile(
      path.join(skillRoot, 'SKILL.md'),
      formatConverter.serializeToSkillMd({ ...skill, instructions }),
      'utf-8'
    )
    allSkills.push({
      name: skill.name,
      description: skill.description,
      path: path.join(skillRoot, 'SKILL.md'),
      skillRoot,
      canonicalPath: skillRoot,
      sourceType: 'created',
      disabled: false,
      deepchatDisabled: false,
      agentLinks: {},
      mutable: true,
      assigned: assignedAgentIds.length > 0,
      assignedAgentIds
    })
  }

  const useExternalSkills = (skills: CanonicalSkill[]) => {
    scans = [
      createExternalScan(
        skills.map((skill) => ({
          name: skill.name,
          description: skill.description,
          path: `/external/skills/${skill.name}`,
          format: 'codex',
          lastModified: new Date()
        }))
      )
    ]
    externalPreviews = skills.map((skill) => ({ skill, warnings: [] }))
  }

  beforeEach(async () => {
    tempRoot = await mkdtemp(path.join(os.tmpdir(), 'deepchat-agent-import-test-'))
    electronState.tempPath = tempRoot
    await mkdir(path.join(tempRoot, 'allSkills'), { recursive: true })
    allSkills = []
    scans = []
    externalPreviews = []
    installImportedSkill = vi
      .fn()
      .mockResolvedValue({ success: true, skillName: 'installed-skill' })
    dependencies = {
      skills: {
        getAllSkills: vi.fn(async () => allSkills),
        installImportedSkill
      },
      external: {
        scanExternalTools: vi.fn(async () => scans),
        previewImport: vi.fn(async () => externalPreviews)
      }
    }
    service = new AgentSkillImportService(dependencies)
  })

  afterEach(async () => {
    await rm(tempRoot, { recursive: true, force: true })
  })

  it('previews identical packages as reusable and reports shared overwrite impact', async () => {
    const sameSkill = createCanonicalSkill('same-skill')
    const conflictSkill = createCanonicalSkill('conflict-skill')
    await addGlobalSkill(sameSkill, ['target-a'])
    await addGlobalSkill(conflictSkill, ['target-a', 'target-b'], '# Existing content')
    useExternalSkills([sameSkill, conflictSkill])

    await expect(
      service.preview({
        source: { kind: 'external', toolId: 'codex' }
      })
    ).resolves.toEqual({
      source: { kind: 'external', toolId: 'codex' },
      items: [
        {
          name: 'conflict-skill',
          description: 'conflict-skill description',
          status: 'conflict',
          suggestedTargetName: 'conflict-skill-copy',
          affectedAgentIds: ['target-a', 'target-b'],
          warning: undefined
        },
        {
          name: 'same-skill',
          description: 'same-skill description',
          status: 'same',
          suggestedTargetName: undefined,
          affectedAgentIds: undefined,
          warning: undefined
        }
      ]
    })
  })

  it('rejects stale overwrite impact and unsafe canonical paths', async () => {
    const conflictSkill = createCanonicalSkill('conflict-skill')
    const unsafeSkill: CanonicalSkill = {
      ...createCanonicalSkill('unsafe-skill'),
      references: [{ name: 'escape.md', relativePath: 'scripts/escape.md', content: 'nope' }]
    }
    await addGlobalSkill(conflictSkill, ['target-a'], '# Existing content')
    useExternalSkills([conflictSkill, unsafeSkill])

    const result = await service.execute({
      source: { kind: 'external', toolId: 'codex' },
      items: [
        { skillName: 'conflict-skill', strategy: 'overwrite', acknowledgedAgentIds: [] },
        { skillName: 'unsafe-skill', strategy: 'skip' }
      ]
    })

    expect(result).toEqual({
      success: false,
      imported: [],
      reused: [],
      skipped: [],
      failed: [
        {
          skillName: 'conflict-skill',
          reason: 'Enabled Agent impact changed; preview the import again.'
        },
        {
          skillName: 'unsafe-skill',
          reason: 'Unsafe imported Skill path: scripts/escape.md'
        }
      ]
    })
    expect(installImportedSkill).not.toHaveBeenCalled()
  })
})

/**
 * FormatConverter Unit Tests
 */
import { describe, it, expect, vi, beforeEach } from 'vitest'
import * as fs from 'fs'
import { FormatConverter, ConversionWarning } from '../../../../src/main/skill/sync/formatConverter'
import type { CanonicalSkill } from '../../../../src/shared/types/skillSync'

// Mock fs module
vi.mock('fs', () => ({
  promises: {
    stat: vi.fn(),
    readdir: vi.fn(),
    readFile: vi.fn()
  }
}))

describe('FormatConverter', () => {
  const converter = new FormatConverter()

  beforeEach(() => {
    vi.clearAllMocks()
  })

  describe('parseExternal', () => {
    it('should parse generic Agents format with agents source', async () => {
      const content = `---
name: shared-skill
description: A shared Agents skill
---

Use the shared instructions.`

      const context = {
        toolId: 'agents',
        filePath: '/home/user/.agents/skills/shared-skill/SKILL.md',
        folderPath: '/home/user/.agents/skills/shared-skill'
      }

      const result = await converter.parseExternal(content, context)

      expect(result.name).toBe('shared-skill')
      expect(result.source?.tool).toBe('agents')
      expect(result.instructions).toContain('shared instructions')
    })

    it('should throw error for unknown tool', async () => {
      const context = {
        toolId: 'unknown-tool',
        filePath: '/path/to/file.md',
        folderPath: '/path/to'
      }

      await expect(converter.parseExternal('content', context)).rejects.toThrow(
        'No adapter found for tool'
      )
    })
  })

  describe('serializeToExternal', () => {
    it('should throw error for unknown tool', () => {
      const skill: CanonicalSkill = {
        name: 'test',
        description: 'test',
        instructions: 'test'
      }

      expect(() => converter.serializeToExternal(skill, 'unknown-tool')).toThrow(
        'No adapter found for tool'
      )
    })
  })

  describe('serializeToSkillMd', () => {
    it('should serialize to DeepChat SKILL.md format', () => {
      const skill: CanonicalSkill = {
        name: 'my-skill',
        description: 'A test skill',
        instructions: 'Do something useful.',
        allowedTools: ['Read']
      }

      const result = converter.serializeToSkillMd(skill)

      expect(result).toContain('---')
      expect(result).toContain('name: my-skill')
      expect(result).toContain('description: A test skill')
      expect(result).toContain('allowed-tools: Read')
      expect(result).toContain('Do something useful.')
    })
  })

  describe('getConversionWarnings', () => {
    it('should warn about lost references', () => {
      const skill: CanonicalSkill = {
        name: 'test',
        description: 'test',
        instructions: 'test',
        references: [{ name: 'ref.md', content: 'content', relativePath: 'references/ref.md' }]
      }

      const warnings = converter.getConversionWarnings(skill, 'windsurf')

      expect(warnings.some((w) => w.field === 'references')).toBe(true)
    })
  })

  describe('autoDetectAndParse', () => {
    it('should detect and parse Copilot format', () => {
      const content = `---
mode: agent
description: A test prompt
---

# Instructions`

      const context = {
        filePath: '/path/to/test.prompt.md',
        folderPath: '/path/to'
      }

      const result = converter.autoDetectAndParse(content, context)

      expect(result).not.toBeNull()
    })
  })

  describe('getToolCapabilities', () => {
    it('should return capabilities for known tool', () => {
      const capabilities = converter.getToolCapabilities('claude-code')

      expect(capabilities).not.toBeNull()
      expect(capabilities?.hasFrontmatter).toBe(true)
      expect(capabilities?.supportsSubfolders).toBe(true)
    })
  })

  describe('getToolConfig', () => {
    it('should return config for known tool', () => {
      const config = converter.getToolConfig('claude-code')

      expect(config).toBeDefined()
      expect(config?.id).toBe('claude-code')
      expect(config?.name).toBe('Claude Code')
    })
  })
})

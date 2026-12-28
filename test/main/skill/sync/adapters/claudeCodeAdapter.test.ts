import { describe, it, expect } from 'vitest'
import { ClaudeCodeAdapter } from '../../../../../src/main/skill/sync/adapters/claudeCodeAdapter'
import type { ParseContext } from '../../../../../src/shared/types/skillSync'
import { checkRoundTrip, createSkill, describeDetection, markdown } from './adapterContract'

describe('ClaudeCodeAdapter', () => {
  const adapter = new ClaudeCodeAdapter()

  describe('getCapabilities', () => {
    it('should return correct capabilities', () => {
      const capabilities = adapter.getCapabilities()

      expect(capabilities.hasFrontmatter).toBe(true)
      expect(capabilities.supportsName).toBe(true)
      expect(capabilities.supportsDescription).toBe(true)
      expect(capabilities.supportsTools).toBe(true)
      expect(capabilities.supportsModel).toBe(false)
      expect(capabilities.supportsSubfolders).toBe(true)
      expect(capabilities.supportsReferences).toBe(true)
      expect(capabilities.supportsScripts).toBe(true)
    })
  })

  describeDetection(adapter, [
    [
      'should not detect content without frontmatter',
      `# My Skill

Just some markdown content.`,
      false
    ],
    [
      'should not detect content with invalid frontmatter',
      markdown('invalid yaml: [', '# Content'),
      false
    ],
    [
      'should not detect frontmatter without name',
      markdown('description: A test skill', '# Instructions'),
      false
    ],
    [
      'should not detect frontmatter without description',
      markdown('name: my-skill', '# Instructions'),
      false
    ],
    [
      'should detect frontmatter with allowed-tools',
      markdown(
        `name: git-skill
description: Git helper
allowed-tools: Read, Grep, Bash(git:*)`,
        '# Git Helper'
      ),
      true
    ]
  ])

  describe('parse', () => {
    const baseContext: ParseContext = {
      toolId: 'claude-code',
      filePath: '/home/user/.claude/skills/my-skill/SKILL.md',
      folderPath: '/home/user/.claude/skills/my-skill'
    }

    it('should parse allowed-tools as comma-separated string', () => {
      const content = markdown(
        `name: git-skill
description: Git helper
allowed-tools: Read, Grep, Bash(git:*)`,
        '# Git Helper'
      )

      const result = adapter.parse(content, baseContext)

      expect(result.allowedTools).toEqual(['Read', 'Grep', 'Bash(git:*)'])
    })

    it('should parse model field', () => {
      const content = markdown(
        `name: special-skill
description: Uses specific model
model: claude-3-opus`,
        '# Content'
      )

      const result = adapter.parse(content, baseContext)

      expect(result.model).toBe('claude-3-opus')
    })

    it('should include source information', () => {
      const content = markdown(
        `name: my-skill
description: Test`,
        'Content'
      )

      const result = adapter.parse(content, baseContext)

      expect(result.source).toEqual({
        tool: 'claude-code',
        originalPath: '/home/user/.claude/skills/my-skill/SKILL.md',
        originalFormat: 'yaml-frontmatter-markdown'
      })
    })

    it('should extract name from folder path when not in frontmatter', () => {
      const content = markdown('description: A skill without name', 'Content')

      const result = adapter.parse(content, baseContext)

      expect(result.name).toBe('my-skill')
    })

    it('should extract name from Windows folder path when not in frontmatter', () => {
      const content = markdown('description: A skill without name', 'Content')

      const result = adapter.parse(content, {
        toolId: 'claude-code',
        filePath: 'C:\\Users\\alice\\.claude\\skills\\my-skill\\SKILL.md',
        folderPath: 'C:\\Users\\alice\\.claude\\skills\\my-skill\\'
      })

      expect(result.name).toBe('my-skill')
    })

    it('should return unnamed-skill when no name available', () => {
      const content = markdown('description: No name skill', 'Content')

      const contextWithoutFolder: ParseContext = {
        toolId: 'claude-code',
        filePath: '/some/path/SKILL.md'
      }

      const result = adapter.parse(content, contextWithoutFolder)

      expect(result.name).toBe('unnamed-skill')
    })

    it('fails closed when conversion would drop declared execution support files', () => {
      const content = markdown(
        `name: my-skill
description: Test
executionSupportPaths:
  - ooxml`,
        'Content'
      )

      expect(() => adapter.parse(content, baseContext)).toThrow(
        'cannot be converted until Skill Sync preserves their support files'
      )
    })
  })

  describe('serialize', () => {
    it('should serialize single allowed tool as string', () => {
      const result = adapter.serialize(createSkill({ name: 'my-skill', allowedTools: ['Read'] }))

      expect(result).toContain('allowed-tools: Read')
    })

    it('should serialize multiple allowed tools as array', () => {
      const result = adapter.serialize(
        createSkill({ name: 'my-skill', allowedTools: ['Read', 'Grep', 'Bash'] })
      )

      expect(result).toContain('allowed-tools:')
      expect(result).toContain('  - Read')
      expect(result).toContain('  - Grep')
      expect(result).toContain('  - Bash')
    })

    it('should serialize model when present', () => {
      const result = adapter.serialize(createSkill({ name: 'my-skill', model: 'claude-3-sonnet' }))

      expect(result).toContain('model: claude-3-sonnet')
    })

    it('should add license when provided in options', () => {
      const result = adapter.serialize(createSkill({ name: 'my-skill' }), { license: 'MIT' })

      expect(result).toContain('license: MIT')
    })

    it('should quote values with special characters', () => {
      const result = adapter.serialize(
        createSkill({ name: 'my-skill', description: 'A skill with: colons and # hashes' })
      )

      expect(result).toContain('description: "A skill with: colons and # hashes"')
    })

    it('should escape quotes in values', () => {
      const result = adapter.serialize(
        createSkill({ name: 'my-skill', description: 'A skill with "quotes"' })
      )

      expect(result).toContain('A skill with \\"quotes\\"')
    })

    it('should not include empty allowedTools array', () => {
      const result = adapter.serialize(createSkill({ name: 'my-skill', allowedTools: [] }))

      expect(result).not.toContain('allowed-tools')
    })
  })

  describe('round-trip conversion', () => {
    it('should preserve data through parse and serialize cycle', () => {
      const original = markdown(
        `name: round-trip-skill
description: Testing round-trip conversion
allowed-tools:
  - Read
  - Grep
tags:
  - test
  - conversion`,
        `# Instructions

This is a test skill with multiple features.

## Steps

1. First step
2. Second step`
      )

      const context: ParseContext = {
        toolId: 'claude-code',
        filePath: '/path/to/SKILL.md'
      }

      const { parsed, reparsed } = checkRoundTrip(adapter, original, context, {
        name: 'round-trip-skill',
        description: 'Testing round-trip conversion',
        allowedTools: ['Read', 'Grep'],
        tags: ['test', 'conversion']
      })
      expect(reparsed.allowedTools).toEqual(parsed.allowedTools)
      expect(reparsed.tags).toEqual(parsed.tags)
      expect(reparsed.instructions).toBe(parsed.instructions)
    })
  })
})

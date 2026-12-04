/**
 * ClaudeCodeAdapter Unit Tests
 */
import { describe, it, expect } from 'vitest'
import { ClaudeCodeAdapter } from '../../../../../src/main/skill/sync/adapters/claudeCodeAdapter'
import type { CanonicalSkill, ParseContext } from '../../../../../src/shared/types/skillSync'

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

  describe('detect', () => {
    it('should not detect content without frontmatter', () => {
      const content = `# My Skill

Just some markdown content.`

      expect(adapter.detect(content)).toBe(false)
    })

    it('should not detect content with invalid frontmatter', () => {
      const content = `---
invalid yaml: [
---

# Content`

      expect(adapter.detect(content)).toBe(false)
    })

    it('should not detect frontmatter without name', () => {
      const content = `---
description: A test skill
---

# Instructions`

      expect(adapter.detect(content)).toBe(false)
    })

    it('should not detect frontmatter without description', () => {
      const content = `---
name: my-skill
---

# Instructions`

      expect(adapter.detect(content)).toBe(false)
    })

    it('should detect frontmatter with allowed-tools', () => {
      const content = `---
name: git-skill
description: Git helper
allowed-tools: Read, Grep, Bash(git:*)
---

# Git Helper`

      expect(adapter.detect(content)).toBe(true)
    })
  })

  describe('parse', () => {
    const baseContext: ParseContext = {
      toolId: 'claude-code',
      filePath: '/home/user/.claude/skills/my-skill/SKILL.md',
      folderPath: '/home/user/.claude/skills/my-skill'
    }

    it('should parse allowed-tools as comma-separated string', () => {
      const content = `---
name: git-skill
description: Git helper
allowed-tools: Read, Grep, Bash(git:*)
---

# Git Helper`

      const result = adapter.parse(content, baseContext)

      expect(result.allowedTools).toEqual(['Read', 'Grep', 'Bash(git:*)'])
    })

    it('should parse model field', () => {
      const content = `---
name: special-skill
description: Uses specific model
model: claude-3-opus
---

# Content`

      const result = adapter.parse(content, baseContext)

      expect(result.model).toBe('claude-3-opus')
    })

    it('should include source information', () => {
      const content = `---
name: my-skill
description: Test
---

Content`

      const result = adapter.parse(content, baseContext)

      expect(result.source).toEqual({
        tool: 'claude-code',
        originalPath: '/home/user/.claude/skills/my-skill/SKILL.md',
        originalFormat: 'yaml-frontmatter-markdown'
      })
    })

    it('should extract name from folder path when not in frontmatter', () => {
      const content = `---
description: A skill without name
---

Content`

      const result = adapter.parse(content, baseContext)

      expect(result.name).toBe('my-skill')
    })

    it('should return unnamed-skill when no name available', () => {
      const content = `---
description: No name skill
---

Content`

      const contextWithoutFolder: ParseContext = {
        toolId: 'claude-code',
        filePath: '/some/path/SKILL.md'
      }

      const result = adapter.parse(content, contextWithoutFolder)

      expect(result.name).toBe('unnamed-skill')
    })

    it('fails closed when conversion would drop declared execution support files', () => {
      const content = `---
name: my-skill
description: Test
executionSupportPaths:
  - ooxml
---

Content`

      expect(() => adapter.parse(content, baseContext)).toThrow(
        'cannot be converted until Skill Sync preserves their support files'
      )
    })
  })

  describe('serialize', () => {
    it('should serialize single allowed tool as string', () => {
      const skill: CanonicalSkill = {
        name: 'my-skill',
        description: 'Test',
        instructions: 'Content',
        allowedTools: ['Read']
      }

      const result = adapter.serialize(skill)

      expect(result).toContain('allowed-tools: Read')
    })

    it('should serialize multiple allowed tools as array', () => {
      const skill: CanonicalSkill = {
        name: 'my-skill',
        description: 'Test',
        instructions: 'Content',
        allowedTools: ['Read', 'Grep', 'Bash']
      }

      const result = adapter.serialize(skill)

      expect(result).toContain('allowed-tools:')
      expect(result).toContain('  - Read')
      expect(result).toContain('  - Grep')
      expect(result).toContain('  - Bash')
    })

    it('should serialize model when present', () => {
      const skill: CanonicalSkill = {
        name: 'my-skill',
        description: 'Test',
        instructions: 'Content',
        model: 'claude-3-sonnet'
      }

      const result = adapter.serialize(skill)

      expect(result).toContain('model: claude-3-sonnet')
    })

    it('should add license when provided in options', () => {
      const skill: CanonicalSkill = {
        name: 'my-skill',
        description: 'Test',
        instructions: 'Content'
      }

      const result = adapter.serialize(skill, { license: 'MIT' })

      expect(result).toContain('license: MIT')
    })

    it('should quote values with special characters', () => {
      const skill: CanonicalSkill = {
        name: 'my-skill',
        description: 'A skill with: colons and # hashes',
        instructions: 'Content'
      }

      const result = adapter.serialize(skill)

      expect(result).toContain('description: "A skill with: colons and # hashes"')
    })

    it('should escape quotes in values', () => {
      const skill: CanonicalSkill = {
        name: 'my-skill',
        description: 'A skill with "quotes"',
        instructions: 'Content'
      }

      const result = adapter.serialize(skill)

      expect(result).toContain('A skill with \\"quotes\\"')
    })

    it('should not include empty allowedTools array', () => {
      const skill: CanonicalSkill = {
        name: 'my-skill',
        description: 'Test',
        instructions: 'Content',
        allowedTools: []
      }

      const result = adapter.serialize(skill)

      expect(result).not.toContain('allowed-tools')
    })
  })

  describe('round-trip conversion', () => {
    it('should preserve data through parse and serialize cycle', () => {
      const original = `---
name: round-trip-skill
description: Testing round-trip conversion
allowed-tools:
  - Read
  - Grep
tags:
  - test
  - conversion
---

# Instructions

This is a test skill with multiple features.

## Steps

1. First step
2. Second step`

      const context: ParseContext = {
        toolId: 'claude-code',
        filePath: '/path/to/SKILL.md'
      }

      const parsed = adapter.parse(original, context)
      expect(parsed).toMatchObject({
        name: 'round-trip-skill',
        description: 'Testing round-trip conversion',
        allowedTools: ['Read', 'Grep'],
        tags: ['test', 'conversion']
      })
      const serialized = adapter.serialize(parsed)
      const reparsed = adapter.parse(serialized, context)

      expect(reparsed.name).toBe(parsed.name)
      expect(reparsed.description).toBe(parsed.description)
      expect(reparsed.allowedTools).toEqual(parsed.allowedTools)
      expect(reparsed.tags).toEqual(parsed.tags)
      expect(reparsed.instructions).toBe(parsed.instructions)
    })
  })
})

/**
 * CopilotAdapter Unit Tests
 */
import { describe, it, expect } from 'vitest'
import { CopilotAdapter } from '../../../../../src/main/skill/sync/adapters/copilotAdapter'
import type { CanonicalSkill, ParseContext } from '../../../../../src/shared/types/skillSync'

describe('CopilotAdapter', () => {
  const adapter = new CopilotAdapter()

  describe('detect', () => {
    it('should detect content with tools array', () => {
      const content = `---
description: A prompt
tools: ['read', 'edit']
---

# Instructions`

      expect(adapter.detect(content)).toBe(true)
    })

    it('should detect content with description but no name', () => {
      const content = `---
description: Just a description
---

# Instructions`

      expect(adapter.detect(content)).toBe(true)
    })

    it('should not detect Claude Code format (has name and description)', () => {
      const content = `---
name: my-skill
description: Claude Code skill
---

# Instructions`

      expect(adapter.detect(content)).toBe(false)
    })
  })

  describe('parse', () => {
    const baseContext: ParseContext = {
      toolId: 'copilot',
      filePath: '/project/.github/prompts/code-review.prompt.md'
    }

    it('should remove .prompt.md extension from name', () => {
      const context: ParseContext = {
        toolId: 'copilot',
        filePath: '/path/my-prompt.prompt.md'
      }

      const content = `---
description: Test
---

Content`

      const result = adapter.parse(content, context)

      expect(result.name).toBe('my-prompt')
    })

    it('should map Copilot tools to DeepChat format', () => {
      const content = `---
description: Tool test
tools: ['read', 'edit', 'runCommands', 'search/codebase']
---

# Content`

      const result = adapter.parse(content, baseContext)

      expect(result.allowedTools).toContain('Read')
      expect(result.allowedTools).toContain('Edit')
      expect(result.allowedTools).toContain('Bash')
      expect(result.allowedTools).toContain('Grep')
    })

    it('should preserve unknown tool names', () => {
      const content = `---
description: Test
tools: ['customTool', 'anotherTool']
---

Content`

      const result = adapter.parse(content, baseContext)

      expect(result.allowedTools).toContain('customTool')
      expect(result.allowedTools).toContain('anotherTool')
    })

    it('should convert #file references to SKILL_ROOT paths', () => {
      const content = `---
description: Test
---

Check #file:'docs/api.md' for API info.
Also see #file:'rules/coding.md' for coding rules.`

      const result = adapter.parse(content, baseContext)

      expect(result.instructions).toContain('${SKILL_ROOT}/references/docs/api.md')
      expect(result.instructions).toContain('${SKILL_ROOT}/references/rules/coding.md')
    })

    it('should deduplicate mapped tools', () => {
      const content = `---
description: Test
tools: ['read', 'read', 'edit']
---

Content`

      const result = adapter.parse(content, baseContext)

      const readCount = result.allowedTools?.filter((t) => t === 'Read').length
      expect(readCount).toBe(1)
    })
  })

  describe('serialize', () => {
    it('should always add agent field', () => {
      const skill: CanonicalSkill = {
        name: 'test',
        description: 'Test',
        instructions: 'Content'
      }

      const result = adapter.serialize(skill)

      expect(result).toContain('agent: agent')
    })

    it('should map DeepChat tools to Copilot format', () => {
      const skill: CanonicalSkill = {
        name: 'test',
        description: 'Test',
        instructions: 'Content',
        allowedTools: ['Read', 'Edit', 'Bash', 'Grep', 'Glob']
      }

      const result = adapter.serialize(skill)

      expect(result).toContain("'read'")
      expect(result).toContain("'edit'")
      expect(result).toContain("'runCommands'")
      expect(result).toContain("'search/codebase'")
    })

    it('should convert SKILL_ROOT references to #file syntax', () => {
      const skill: CanonicalSkill = {
        name: 'test',
        description: 'Test',
        instructions: 'See ${SKILL_ROOT}/references/docs/api.md for details.'
      }

      const result = adapter.serialize(skill)

      expect(result).toContain("#file:'docs/api.md'")
    })

    it('should add references as #file references', () => {
      const skill: CanonicalSkill = {
        name: 'test',
        description: 'Test',
        instructions: 'Main content.',
        references: [
          { name: 'guide.md', content: 'Guide', relativePath: 'references/guide.md' },
          { name: 'rules.md', content: 'Rules', relativePath: 'references/rules.md' }
        ]
      }

      const result = adapter.serialize(skill)

      expect(result).toContain('## References')
      expect(result).toContain("#file:'references/guide.md'")
      expect(result).toContain("#file:'references/rules.md'")
    })

    it('should quote description with special characters', () => {
      const skill: CanonicalSkill = {
        name: 'test',
        description: 'A prompt: with special #chars',
        instructions: 'Content'
      }

      const result = adapter.serialize(skill)

      expect(result).toContain('"A prompt: with special #chars"')
    })

    it('should output only content when no frontmatter needed', () => {
      const skill: CanonicalSkill = {
        name: 'test',
        description: '',
        instructions: 'Just content'
      }

      const result = adapter.serialize(skill)

      // Should still have agent field
      expect(result).toContain('agent: agent')
    })

    it('should deduplicate mapped tools', () => {
      const skill: CanonicalSkill = {
        name: 'test',
        description: 'Test',
        instructions: 'Content',
        allowedTools: ['Grep', 'Glob'] // Both map to search/codebase
      }

      const result = adapter.serialize(skill)

      const matches = result.match(/'search\/codebase'/g)
      expect(matches?.length).toBe(1)
    })
  })

  describe('round-trip conversion', () => {
    it('should preserve data through parse and serialize cycle', () => {
      const original = `---
description: A code review prompt
agent: agent
model: gpt-4
tools: ['read', 'edit']
---

# Code Review

Review the code carefully.

Check #file:'docs/standards.md' for coding standards.`

      const context: ParseContext = {
        toolId: 'copilot',
        filePath: '/path/to/review.prompt.md'
      }

      const parsed = adapter.parse(original, context)
      expect(parsed).toMatchObject({
        name: 'review',
        description: 'A code review prompt',
        model: 'gpt-4'
      })
      const serialized = adapter.serialize(parsed)
      const reparsed = adapter.parse(serialized, context)

      expect(reparsed.name).toBe(parsed.name)
      expect(reparsed.description).toBe(parsed.description)
      expect(reparsed.model).toBe(parsed.model)
      expect(reparsed.allowedTools).toEqual(parsed.allowedTools)
    })
  })
})

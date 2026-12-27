import { describe, it, expect } from 'vitest'
import { CopilotAdapter } from '../../../../../src/main/skill/sync/adapters/copilotAdapter'
import type { ParseContext } from '../../../../../src/shared/types/skillSync'
import { checkRoundTrip, createSkill, describeDetection, markdown } from './adapterContract'

describe('CopilotAdapter', () => {
  const adapter = new CopilotAdapter()

  describeDetection(adapter, [
    [
      'should detect content with tools array',
      markdown(
        `description: A prompt
tools: ['read', 'edit']`,
        '# Instructions'
      ),
      true
    ],
    [
      'should detect content with description but no name',
      markdown('description: Just a description', '# Instructions'),
      true
    ],
    [
      'should not detect Claude Code format (has name and description)',
      markdown(
        `name: my-skill
description: Claude Code skill`,
        '# Instructions'
      ),
      false
    ]
  ])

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

      const content = markdown('description: Test', 'Content')

      const result = adapter.parse(content, context)

      expect(result.name).toBe('my-prompt')
    })

    it('should extract name from Windows file paths', () => {
      const context: ParseContext = {
        toolId: 'copilot',
        filePath: 'C:\\Users\\alice\\project\\.github\\prompts\\code-review.prompt.md'
      }

      const result = adapter.parse(markdown('description: Test', 'Content'), context)

      expect(result.name).toBe('code-review')
    })

    it('should strip only one suffix so similar names stay distinct', () => {
      const names = ['review.prompt.md', 'review.md.prompt.md'].map(
        (file) =>
          adapter.parse(markdown('description: Test', 'Content'), {
            toolId: 'copilot',
            filePath: `C:\\Users\\alice\\project\\.github\\prompts\\${file}`
          }).name
      )

      expect(names).toEqual(['review', 'review.md'])
    })

    it('should map Copilot tools to DeepChat format', () => {
      const content = markdown(
        `description: Tool test
tools: ['read', 'edit', 'runCommands', 'search/codebase']`,
        '# Content'
      )

      const result = adapter.parse(content, baseContext)

      expect(result.allowedTools).toContain('Read')
      expect(result.allowedTools).toContain('Edit')
      expect(result.allowedTools).toContain('Bash')
      expect(result.allowedTools).toContain('Grep')
    })

    it('should preserve unknown tool names', () => {
      const content = markdown(
        `description: Test
tools: ['customTool', 'anotherTool']`,
        'Content'
      )

      const result = adapter.parse(content, baseContext)

      expect(result.allowedTools).toContain('customTool')
      expect(result.allowedTools).toContain('anotherTool')
    })

    it('should convert #file references to SKILL_ROOT paths', () => {
      const content = markdown(
        'description: Test',
        `Check #file:'docs/api.md' for API info.
Also see #file:'rules/coding.md' for coding rules.`
      )

      const result = adapter.parse(content, baseContext)

      expect(result.instructions).toContain('${SKILL_ROOT}/references/docs/api.md')
      expect(result.instructions).toContain('${SKILL_ROOT}/references/rules/coding.md')
    })

    it('should deduplicate mapped tools', () => {
      const content = markdown(
        `description: Test
tools: ['read', 'read', 'edit']`,
        'Content'
      )

      const result = adapter.parse(content, baseContext)

      const readCount = result.allowedTools?.filter((t) => t === 'Read').length
      expect(readCount).toBe(1)
    })
  })

  describe('serialize', () => {
    it('should always add agent field', () => {
      const result = adapter.serialize(createSkill())

      expect(result).toContain('agent: agent')
    })

    it('should map DeepChat tools to Copilot format', () => {
      const result = adapter.serialize(
        createSkill({ allowedTools: ['Read', 'Edit', 'Bash', 'Grep', 'Glob'] })
      )

      expect(result).toContain("'read'")
      expect(result).toContain("'edit'")
      expect(result).toContain("'runCommands'")
      expect(result).toContain("'search/codebase'")
    })

    it('should convert SKILL_ROOT references to #file syntax', () => {
      const result = adapter.serialize(
        createSkill({ instructions: 'See ${SKILL_ROOT}/references/docs/api.md for details.' })
      )

      expect(result).toContain("#file:'docs/api.md'")
    })

    it('should add references as #file references', () => {
      const result = adapter.serialize(
        createSkill({
          instructions: 'Main content.',
          references: [
            { name: 'guide.md', content: 'Guide', relativePath: 'references/guide.md' },
            { name: 'rules.md', content: 'Rules', relativePath: 'references/rules.md' }
          ]
        })
      )

      expect(result).toContain('## References')
      expect(result).toContain("#file:'references/guide.md'")
      expect(result).toContain("#file:'references/rules.md'")
    })

    it('should quote description with special characters', () => {
      const result = adapter.serialize(
        createSkill({ description: 'A prompt: with special #chars' })
      )

      expect(result).toContain('"A prompt: with special #chars"')
    })

    it('should output only content when no frontmatter needed', () => {
      const result = adapter.serialize(
        createSkill({ description: '', instructions: 'Just content' })
      )

      expect(result).toContain('agent: agent')
    })

    it('should deduplicate mapped tools', () => {
      const result = adapter.serialize(createSkill({ allowedTools: ['Grep', 'Glob'] }))

      const matches = result.match(/'search\/codebase'/g)
      expect(matches?.length).toBe(1)
    })
  })

  describe('round-trip conversion', () => {
    it('should preserve data through parse and serialize cycle', () => {
      const original = markdown(
        `description: A code review prompt
agent: agent
model: gpt-4
tools: ['read', 'edit']`,
        `# Code Review

Review the code carefully.

Check #file:'docs/standards.md' for coding standards.`
      )

      const context: ParseContext = {
        toolId: 'copilot',
        filePath: '/path/to/review.prompt.md'
      }

      const { parsed, reparsed } = checkRoundTrip(adapter, original, context, {
        name: 'review',
        description: 'A code review prompt',
        model: 'gpt-4'
      })
      expect(reparsed.model).toBe(parsed.model)
      expect(reparsed.allowedTools).toEqual(parsed.allowedTools)
    })
  })
})

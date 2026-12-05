import { describe, it, expect } from 'vitest'
import { KiroAdapter } from '../../../../../src/main/skill/sync/adapters/kiroAdapter'
import type { ParseContext, KiroExportOptions } from '../../../../../src/shared/types/skillSync'
import { createSkill, describeDetection, markdown } from './adapterContract'

describe('KiroAdapter', () => {
  const adapter = new KiroAdapter()

  describeDetection(adapter, [
    [
      'should detect content with inclusion field (always)',
      markdown('inclusion: always', '# Instructions'),
      true
    ],
    [
      'should detect content with file_patterns array',
      markdown('file_patterns: ["*.py"]', '# Instructions'),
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
      toolId: 'kiro',
      filePath: '/project/.kiro/steering/coding-standards.md'
    }

    it('should convert title to kebab-case', () => {
      const content = markdown('title: My Custom Steering File', 'Content')

      const result = adapter.parse(content, baseContext)

      expect(result.name).toBe('my-custom-steering-file')
    })

    it('should use filename as fallback name', () => {
      const content = markdown('inclusion: always', 'Content')

      const context: ParseContext = {
        toolId: 'kiro',
        filePath: '/path/fallback-name.md'
      }

      const result = adapter.parse(content, context)

      expect(result.name).toBe('fallback-name')
    })

    it('should handle multi-line blockquote description', () => {
      const content = markdown(
        'title: Test',
        `> This is a multi-line
> blockquote description.

# Instructions`
      )

      const result = adapter.parse(content, baseContext)

      expect(result.description).toBe('This is a multi-line blockquote description.')
    })

    it('should handle empty description when no blockquote', () => {
      const content = markdown(
        'title: Test',
        `# Instructions

Start with heading.`
      )

      const result = adapter.parse(content, baseContext)

      expect(result.description).toBe('')
    })

    it('should embed Kiro meta info as comments in instructions', () => {
      const content = markdown(
        `title: Conditional
inclusion: conditional
file_patterns: ["*.ts", "*.tsx"]`,
        '# Instructions'
      )

      const result = adapter.parse(content, baseContext)

      expect(result.instructions).toContain('<!-- Kiro inclusion: conditional -->')
      expect(result.instructions).toContain('<!-- file_patterns: *.ts, *.tsx -->')
    })

    it('should handle inclusion: always', () => {
      const content = markdown(
        `title: Always Active
inclusion: always`,
        '# Instructions'
      )

      const result = adapter.parse(content, baseContext)

      expect(result.instructions).toContain('<!-- Kiro inclusion: always -->')
    })
  })

  describe('serialize', () => {
    it('should convert name to title in frontmatter', () => {
      const result = adapter.serialize(
        createSkill({
          name: 'coding-standards',
          description: '',
          instructions: '# Standards\n\nFollow these.'
        })
      )

      expect(result).toContain('title: Coding Standards')
    })

    it('should embed description as blockquote', () => {
      const result = adapter.serialize(
        createSkill({
          description: 'This is the skill description',
          instructions: '# Instructions\n\nDo something.'
        })
      )

      expect(result).toContain('> This is the skill description')
    })

    it('should set inclusion mode from options', () => {
      const options: KiroExportOptions = {
        inclusion: 'always'
      }

      const result = adapter.serialize(createSkill({ description: '' }), options)

      expect(result).toContain('inclusion: always')
    })

    it('should remove Kiro meta comments from instructions', () => {
      const result = adapter.serialize(
        createSkill({
          description: '',
          instructions:
            '<!-- Kiro inclusion: conditional -->\n<!-- file_patterns: *.ts -->\n\n# Instructions'
        })
      )

      expect(result).not.toContain('<!-- Kiro inclusion:')
      expect(result).not.toContain('<!-- file_patterns:')
      expect(result).toContain('# Instructions')
    })

    it('should handle on-demand inclusion mode', () => {
      const options: KiroExportOptions = {
        inclusion: 'on-demand'
      }

      const result = adapter.serialize(createSkill({ description: '' }), options)

      expect(result).toContain('inclusion: on-demand')
    })

    it('should quote title with special characters', () => {
      const result = adapter.serialize(createSkill({ name: 'special-chars', description: '' }))

      expect(result).toContain('title: Special Chars')
    })

    it('should handle empty instructions', () => {
      const result = adapter.serialize(
        createSkill({ name: 'empty', description: 'Description only', instructions: '' })
      )

      expect(result).toContain('> Description only')
    })
  })

  describe('round-trip conversion', () => {
    it('should preserve data through parse and serialize cycle', () => {
      const original = markdown(
        `title: My Steering File
inclusion: conditional
file_patterns: ["*.ts", "*.tsx"]`,
        `> This is a description embedded as blockquote.

# Instructions

Follow these guidelines for TypeScript files.`
      )

      const context: ParseContext = {
        toolId: 'kiro',
        filePath: '/path/to/steering.md'
      }

      const parsed = adapter.parse(original, context)

      expect(parsed.name).toBe('my-steering-file')
      expect(parsed.description).toBe('This is a description embedded as blockquote.')
      expect(parsed.instructions).toContain('Kiro inclusion: conditional')

      const options: KiroExportOptions = {
        inclusion: 'conditional',
        filePatterns: ['*.ts', '*.tsx']
      }
      const serialized = adapter.serialize(parsed, options)

      expect(serialized).toContain('title: My Steering File')
      expect(serialized).toContain('inclusion: conditional')
      expect(serialized).toContain('file_patterns:')
    })
  })
})

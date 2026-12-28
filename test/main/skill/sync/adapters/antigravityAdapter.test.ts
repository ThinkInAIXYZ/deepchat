import { describe, it, expect } from 'vitest'
import { AntigravityAdapter } from '../../../../../src/main/skill/sync/adapters/antigravityAdapter'
import type { ParseContext } from '../../../../../src/shared/types/skillSync'
import { checkRoundTrip, createSkill, describeDetection, markdown } from './adapterContract'

describe('AntigravityAdapter', () => {
  const adapter = new AntigravityAdapter()

  describeDetection(adapter, [
    [
      'should detect content with numbered steps pattern',
      markdown(
        'description: Test workflow',
        `### 1. First Step

Do first thing.

### 2. Second Step

Do second thing.`
      ),
      true
    ],
    [
      'should detect content with "Step N" pattern',
      markdown(
        'description: Another workflow',
        `### Step 1

Do something.

### Step 2

Do more.`
      ),
      true
    ],
    [
      'should not detect content with name in frontmatter (Claude Code)',
      markdown(
        `name: my-skill
description: A skill`,
        `## Steps

### 1. Step`
      ),
      false
    ],
    [
      'should not detect content with tools in frontmatter (Copilot)',
      markdown(
        `description: A prompt
tools: ['read', 'edit']`,
        `## Steps

### 1. Step`
      ),
      false
    ],
    [
      'should not detect content with title in frontmatter (Kiro)',
      markdown(
        `title: My Steering
description: A steering file`,
        `## Steps

### 1. Step`
      ),
      false
    ],
    [
      'should not detect content with inclusion in frontmatter (Kiro)',
      markdown(
        `description: Test
inclusion: always`,
        `## Steps

### 1. Step`
      ),
      false
    ],
    [
      'should not detect description-only frontmatter without steps',
      markdown(
        'description: Just a prompt',
        `# Instructions

Do something without steps.`
      ),
      false
    ]
  ])

  describe('parse', () => {
    const baseContext: ParseContext = {
      toolId: 'antigravity',
      filePath: '/project/.idx/workflows/build-deploy.md'
    }

    it('should use body as instructions', () => {
      const content = markdown(
        'description: Test',
        `## Steps

### 1. First Step

First instruction.

### 2. Second Step

Second instruction.`
      )

      const result = adapter.parse(content, baseContext)

      expect(result.instructions).toContain('## Steps')
      expect(result.instructions).toContain('### 1. First Step')
      expect(result.instructions).toContain('### 2. Second Step')
    })

    it('should handle missing description field', () => {
      const content = markdown(
        'other: field',
        `## Steps

### 1. Step`
      )

      const result = adapter.parse(content, baseContext)

      expect(result.description).toBe('')
    })

    it('should extract name from Windows file paths', () => {
      const context: ParseContext = {
        toolId: 'antigravity',
        filePath: 'C:\\Users\\alice\\project\\.agent\\workflows\\build.md.deploy.md'
      }

      const result = adapter.parse(
        markdown('description: Test', '## Steps\n\n### 1. Step'),
        context
      )

      expect(result.name).toBe('build.md.deploy')
    })
  })

  describe('serialize', () => {
    it('should not add frontmatter when no description', () => {
      const result = adapter.serialize(
        createSkill({ name: 'simple', description: '', instructions: '## Steps\n\n### 1. Do it' })
      )

      expect(result).not.toContain('---')
      expect(result).toContain('## Steps')
    })

    it('should wrap non-steps content in steps structure', () => {
      const result = adapter.serialize(
        createSkill({
          name: 'simple',
          description: 'A simple workflow',
          instructions: 'Just run this command.'
        })
      )

      expect(result).toContain('## Steps')
      expect(result).toContain('### 1. Execute')
      expect(result).toContain('Just run this command.')
    })

    it('should detect "### Step N" format as steps structure', () => {
      const result = adapter.serialize(
        createSkill({ instructions: '### Step 1\n\nFirst.\n\n### Step 2\n\nSecond.' })
      )

      expect(result).not.toMatch(/## Steps[\s\S]*### 1. Execute/)
      expect(result).toContain('### Step 1')
    })

    it('should quote description with special characters', () => {
      const result = adapter.serialize(
        createSkill({
          description: 'A workflow: with special #characters',
          instructions: '## Steps\n\n### 1. Do'
        })
      )

      expect(result).toContain('"A workflow: with special #characters"')
    })

    it('should escape quotes in description', () => {
      const result = adapter.serialize(
        createSkill({
          description: 'A workflow with "quotes"',
          instructions: '## Steps\n\n### 1. Do'
        })
      )

      expect(result).toContain('\\"quotes\\"')
    })
  })

  describe('round-trip conversion', () => {
    it('should preserve data through parse and serialize cycle', () => {
      const original = markdown(
        'description: A comprehensive build workflow',
        `## Steps

### 1. Install Dependencies

Run npm install to install all dependencies.

### 2. Run Linter

Run npm run lint to check code quality.

### 3. Run Tests

Run npm test to execute the test suite.

### 4. Build

Run npm run build to create production build.`
      )

      const context: ParseContext = {
        toolId: 'antigravity',
        filePath: '/path/to/build.md'
      }

      const { reparsed } = checkRoundTrip(adapter, original, context, {
        name: 'build',
        description: 'A comprehensive build workflow'
      })
      expect(reparsed.instructions).toContain('## Steps')
      expect(reparsed.instructions).toContain('### 1.')
      expect(reparsed.instructions).toContain('### 2.')
      expect(reparsed.instructions).toContain('### 3.')
      expect(reparsed.instructions).toContain('### 4.')
    })
  })
})

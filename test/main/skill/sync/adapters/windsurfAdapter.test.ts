import { describe, it, expect } from 'vitest'
import { WindsurfAdapter } from '../../../../../src/main/skill/sync/adapters/windsurfAdapter'
import type { ParseContext } from '../../../../../src/shared/types/skillSync'
import { checkRoundTrip, createSkill, describeDetection, markdown } from './adapterContract'

describe('WindsurfAdapter', () => {
  const adapter = new WindsurfAdapter()

  describeDetection(adapter, [
    [
      'should detect workflow with numbered steps only',
      `# Build Workflow

Build the project.

### 1. Install Dependencies

Run npm install.

### 2. Run Build

Run npm run build.`,
      true
    ],
    [
      'should not detect content with frontmatter',
      markdown(
        'name: workflow',
        `# My Workflow

## Steps

### 1. Step One`
      ),
      false
    ],
    [
      'should not detect plain markdown without steps',
      `# My Command

This is just a command without steps.

## Guidelines

Some guidelines.`,
      false
    ],
    [
      'should detect content with "### 1." format without ## Steps header',
      `# Test Workflow

Description.

### 1. Prepare

Do prep.

### 2. Execute

Run it.`,
      true
    ]
  ])

  describe('parse', () => {
    const baseContext: ParseContext = {
      toolId: 'windsurf',
      filePath: '/project/.windsurf/workflows/code-review.md'
    }

    it('should extract name without Workflow suffix when not present', () => {
      const content = `# Simple Task

Do task.

## Steps

### 1. Execute

Run.`

      const result = adapter.parse(content, baseContext)

      expect(result.name).toBe('simple-task')
    })

    it('should use full content as instructions if no ## Steps', () => {
      const content = `# Quick Workflow

Just do it.

### 1. Only Step

Execute.`

      const result = adapter.parse(content, baseContext)

      expect(result.instructions).toBe(content.trim())
    })

    it('should use filename as fallback name', () => {
      const content = `No title here.

## Steps

### 1. Step`

      const context: ParseContext = {
        toolId: 'windsurf',
        filePath: '/path/fallback-workflow.md'
      }

      const result = adapter.parse(content, context)

      expect(result.name).toBe('fallback-workflow')
    })
  })

  describe('serialize', () => {
    it('should add Workflow suffix to title', () => {
      const result = adapter.serialize(
        createSkill({
          name: 'code-review',
          description: 'Review code quality',
          instructions: '## Steps\n\n### 1. Review\n\nCheck code.'
        })
      )

      expect(result).toContain('# Code Review Workflow')
    })

    it('should wrap non-steps content in steps structure', () => {
      const result = adapter.serialize(
        createSkill({
          name: 'simple',
          description: 'Simple workflow',
          instructions: 'Just do this thing.'
        })
      )

      expect(result).toContain('## Steps')
      expect(result).toContain('### 1. Execute')
      expect(result).toContain('Just do this thing.')
    })

    it('should detect "### Step N" format as steps structure', () => {
      const result = adapter.serialize(
        createSkill({ instructions: '### Step 1\n\nDo something.\n\n### Step 2\n\nDo more.' })
      )

      expect(result).toContain('### Step 1')
      expect(result).not.toMatch(/## Steps[\s\S]*### 1. Execute/)
    })

    it('should convert kebab-case name to title case', () => {
      const result = adapter.serialize(
        createSkill({ name: 'multi-word-workflow-name', instructions: '## Steps\n\n### 1. Step' })
      )

      expect(result).toContain('# Multi Word Workflow Name Workflow')
    })
  })

  describe('round-trip conversion', () => {
    it('should preserve data through parse and serialize cycle', () => {
      const original = `# Build And Test Workflow

This workflow builds and tests the project.

## Steps

### 1. Install Dependencies

Run npm install.

### 2. Run Build

Run npm run build.

### 3. Run Tests

Run npm test.`

      const context: ParseContext = {
        toolId: 'windsurf',
        filePath: '/path/to/workflow.md'
      }

      const { reparsed } = checkRoundTrip(adapter, original, context, {
        name: 'build-and-test',
        description: 'This workflow builds and tests the project.'
      })
      expect(reparsed.instructions).toContain('## Steps')
      expect(reparsed.instructions).toContain('### 1.')
      expect(reparsed.instructions).toContain('### 2.')
      expect(reparsed.instructions).toContain('### 3.')
    })
  })
})

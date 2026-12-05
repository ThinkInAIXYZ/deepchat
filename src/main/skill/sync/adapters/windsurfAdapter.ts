import { formatWorkflowSteps, nameFromMarkdownPath, nameToTitle, titleToName } from './markdown'
import type {
  IFormatAdapter,
  CanonicalSkill,
  ParseContext,
  FormatCapabilities
} from '@shared/types/skillSync'

export class WindsurfAdapter implements IFormatAdapter {
  readonly id = 'windsurf'
  readonly name = 'Windsurf'

  parse(content: string, context: ParseContext): CanonicalSkill {
    const lines = content.split('\n')

    const name = this.extractName(lines, context)

    const description = this.extractDescription(lines)

    const instructions = this.extractStepsSection(lines, content)

    return {
      name,
      description,
      instructions,
      source: {
        tool: this.id,
        originalPath: context.filePath,
        originalFormat: 'steps-markdown'
      }
    }
  }

  serialize(skill: CanonicalSkill, _options?: Record<string, unknown>): string {
    const title = nameToTitle(skill.name) + ' Workflow'
    return `# ${title}\n\n${skill.description}\n\n${formatWorkflowSteps(skill.instructions)}`.trim()
  }

  detect(content: string): boolean {
    if (content.trim().startsWith('---')) {
      return false
    }

    const lines = content.split('\n')

    const hasStepsSection = lines.some((line) => line.trim() === '## Steps')

    const hasNumberedSteps = lines.some((line) => /^### \d+\./.test(line.trim()))

    return hasStepsSection || hasNumberedSteps
  }

  getCapabilities(): FormatCapabilities {
    return {
      hasFrontmatter: false,
      supportsName: true,
      supportsDescription: true,
      supportsTools: false,
      supportsModel: false,
      supportsSubfolders: false,
      supportsReferences: false,
      supportsScripts: false
    }
  }

  private extractName(lines: string[], context: ParseContext): string {
    const titleLine = lines.find((line) => line.startsWith('# '))

    if (titleLine) {
      let title = titleLine.replace('# ', '').trim()
      if (title.endsWith(' Workflow')) {
        title = title.slice(0, -9)
      }
      return titleToName(title)
    }

    return nameFromMarkdownPath(context.filePath)
  }

  private extractDescription(lines: string[]): string {
    const titleIndex = lines.findIndex((line) => line.startsWith('# '))
    const stepsIndex = lines.findIndex((line) => line.trim() === '## Steps')

    if (titleIndex === -1) {
      return ''
    }

    const endIndex = stepsIndex >= 0 ? stepsIndex : lines.length

    for (let i = titleIndex + 1; i < endIndex; i++) {
      const line = lines[i].trim()
      if (line === '') {
        continue
      }
      if (line.startsWith('#')) {
        break
      }
      return line
    }

    return ''
  }

  private extractStepsSection(lines: string[], fullContent: string): string {
    const stepsIndex = lines.findIndex((line) => line.trim() === '## Steps')

    if (stepsIndex >= 0) {
      return lines.slice(stepsIndex).join('\n').trim()
    }

    return fullContent.trim()
  }
}

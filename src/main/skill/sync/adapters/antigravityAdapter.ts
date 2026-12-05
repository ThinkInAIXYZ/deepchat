import { parseSkillFrontmatter as matter } from '@/skill/frontmatter'
import { formatWorkflowSteps, nameFromMarkdownPath } from './markdown'
import { formatYamlValue } from './yamlFrontmatter'
import type {
  IFormatAdapter,
  CanonicalSkill,
  ParseContext,
  FormatCapabilities
} from '@shared/types/skillSync'

export class AntigravityAdapter implements IFormatAdapter {
  readonly id = 'antigravity'
  readonly name = 'Antigravity'

  parse(content: string, context: ParseContext): CanonicalSkill {
    const { data, content: body } = matter(content)

    const name = nameFromMarkdownPath(context.filePath)

    const description = typeof data.description === 'string' ? data.description : ''

    return {
      name,
      description,
      instructions: body.trim(),
      source: {
        tool: this.id,
        originalPath: context.filePath,
        originalFormat: 'antigravity-workflow'
      }
    }
  }

  serialize(skill: CanonicalSkill, _options?: Record<string, unknown>): string {
    const header = skill.description
      ? `---\ndescription: ${formatYamlValue(skill.description)}\n---\n\n`
      : ''
    return (header + formatWorkflowSteps(skill.instructions)).trim()
  }

  detect(content: string): boolean {
    const hasFrontmatter = content.trim().startsWith('---')

    if (hasFrontmatter) {
      try {
        const { data, content: body } = matter(content)

        const hasDescriptionOnly =
          typeof data.description === 'string' &&
          !data.name &&
          !data.tools &&
          !data.title &&
          !data.inclusion

        const hasStepsStructure =
          body.includes('## Steps') || /^### \d+\./m.test(body) || /^### Step \d+/im.test(body)

        return hasDescriptionOnly && hasStepsStructure
      } catch {
        return false
      }
    }

    return false
  }

  getCapabilities(): FormatCapabilities {
    return {
      hasFrontmatter: true,
      supportsName: false,
      supportsDescription: true,
      supportsTools: false,
      supportsModel: false,
      supportsSubfolders: false,
      supportsReferences: false,
      supportsScripts: false
    }
  }
}

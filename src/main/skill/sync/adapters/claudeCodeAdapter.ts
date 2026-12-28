import { parseSkillFrontmatter as matter } from '@/skill/frontmatter'
import { baseNameFromPath } from './markdown'
import { serializeFrontmatter } from './yamlFrontmatter'
import type {
  IFormatAdapter,
  CanonicalSkill,
  ParseContext,
  FormatCapabilities
} from '@shared/types/skillSync'

export class ClaudeCodeAdapter implements IFormatAdapter {
  readonly id: string = 'claude-code'
  readonly name: string = 'Claude Code'

  parse(content: string, context: ParseContext): CanonicalSkill {
    const { data, content: body } = matter(content)
    if (data.executionSupportPaths !== undefined) {
      throw new Error(
        'Skills with executionSupportPaths cannot be converted until Skill Sync preserves their support files'
      )
    }

    const name = this.extractName(data, context)

    const description = this.extractDescription(data)

    const allowedTools = this.parseAllowedTools(data['allowed-tools'])

    return {
      name,
      description,
      instructions: body.trim(),
      allowedTools,
      model: data.model,
      tags: data.tags,
      source: {
        tool: this.id,
        originalPath: context.filePath,
        originalFormat: 'yaml-frontmatter-markdown'
      }
    }
  }

  serialize(skill: CanonicalSkill, options?: Record<string, unknown>): string {
    const frontmatter: Record<string, unknown> = {
      name: skill.name,
      description: skill.description
    }

    if (skill.allowedTools && skill.allowedTools.length > 0) {
      if (skill.allowedTools.length === 1) {
        frontmatter['allowed-tools'] = skill.allowedTools[0]
      } else {
        frontmatter['allowed-tools'] = skill.allowedTools
      }
    }

    if (skill.model) {
      frontmatter.model = skill.model
    }

    if (skill.tags && skill.tags.length > 0) {
      frontmatter.tags = skill.tags
    }

    if (options?.license) {
      frontmatter.license = options.license
    }

    return serializeFrontmatter(frontmatter, 'skill-md') + skill.instructions
  }

  detect(content: string): boolean {
    if (!content.startsWith('---')) {
      return false
    }

    try {
      const { data } = matter(content)
      return typeof data.name === 'string' && typeof data.description === 'string'
    } catch {
      return false
    }
  }

  getCapabilities(): FormatCapabilities {
    return {
      hasFrontmatter: true,
      supportsName: true,
      supportsDescription: true,
      supportsTools: true,
      supportsModel: false,
      supportsSubfolders: true,
      supportsReferences: true,
      supportsScripts: true
    }
  }

  private extractName(data: Record<string, unknown>, context: ParseContext): string {
    if (typeof data.name === 'string' && data.name.trim()) {
      return data.name.trim()
    }

    if (context.folderPath) {
      return baseNameFromPath(context.folderPath) || 'unnamed-skill'
    }

    return 'unnamed-skill'
  }

  private extractDescription(data: Record<string, unknown>): string {
    if (typeof data.description === 'string') {
      return data.description.trim()
    }
    return ''
  }

  private parseAllowedTools(value: unknown): string[] | undefined {
    if (!value) {
      return undefined
    }

    if (typeof value === 'string') {
      return value
        .split(',')
        .map((s) => s.trim())
        .filter((s) => s.length > 0)
    }

    if (Array.isArray(value)) {
      return value.filter((s): s is string => typeof s === 'string' && s.trim().length > 0)
    }

    return undefined
  }
}

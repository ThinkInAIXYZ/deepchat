import { parseSkillFrontmatter as matter } from '@/skill/frontmatter'
import { nameFromMarkdownPath, nameToTitle, titleToName } from './markdown'
import { serializeFrontmatter } from './yamlFrontmatter'
import type {
  IFormatAdapter,
  CanonicalSkill,
  ParseContext,
  FormatCapabilities,
  KiroExportOptions
} from '@shared/types/skillSync'

export class KiroAdapter implements IFormatAdapter {
  readonly id = 'kiro'
  readonly name = 'Kiro'

  parse(content: string, context: ParseContext): CanonicalSkill {
    const { data, content: body } = matter(content)

    const name = this.extractName(data, context)

    const { description, instructions } = this.extractDescriptionAndInstructions(body)

    const skill: CanonicalSkill = {
      name,
      description,
      instructions: instructions.trim(),
      source: {
        tool: this.id,
        originalPath: context.filePath,
        originalFormat: 'kiro-steering'
      }
    }

    if (data.inclusion || data.file_patterns) {
      const kiroMeta = this.buildKiroMetaComment(data)
      skill.instructions = kiroMeta + instructions.trim()
    }

    return skill
  }

  serialize(skill: CanonicalSkill, options?: Record<string, unknown>): string {
    const frontmatter: Record<string, unknown> = { title: nameToTitle(skill.name) }
    const kiroOptions = options as KiroExportOptions | undefined

    if (kiroOptions?.inclusion) {
      frontmatter.inclusion = kiroOptions.inclusion

      if (kiroOptions.inclusion === 'conditional' && kiroOptions.filePatterns?.length) {
        frontmatter.file_patterns = kiroOptions.filePatterns
      }
    }

    let instructions = this.removeKiroMetaComments(skill.instructions)

    if (skill.description) {
      instructions = `> ${skill.description}\n\n${instructions}`
    }

    return serializeFrontmatter(frontmatter, 'kiro') + instructions.trim()
  }

  detect(content: string): boolean {
    if (!content.trim().startsWith('---')) {
      return false
    }

    try {
      const { data } = matter(content)

      const hasKiroFields =
        typeof data.title === 'string' ||
        data.inclusion === 'always' ||
        data.inclusion === 'conditional' ||
        Array.isArray(data.file_patterns)

      const hasClaudeCodeFields =
        typeof data.name === 'string' && typeof data.description === 'string'

      return hasKiroFields && !hasClaudeCodeFields
    } catch {
      return false
    }
  }

  getCapabilities(): FormatCapabilities {
    return {
      hasFrontmatter: true,
      supportsName: true,
      supportsDescription: false,
      supportsTools: false,
      supportsModel: false,
      supportsSubfolders: false,
      supportsReferences: false,
      supportsScripts: false
    }
  }

  private extractName(data: Record<string, unknown>, context: ParseContext): string {
    if (typeof data.title === 'string' && data.title.trim()) {
      return titleToName(data.title.trim())
    }

    return nameFromMarkdownPath(context.filePath)
  }

  private extractDescriptionAndInstructions(body: string): {
    description: string
    instructions: string
  } {
    const lines = body.split('\n')
    let description = ''
    let instructionsStartIndex = 0

    for (let i = 0; i < lines.length; i++) {
      const line = lines[i].trim()

      if (line === '') {
        continue
      }

      if (line.startsWith('> ')) {
        description = line.slice(2).trim()
        instructionsStartIndex = i + 1

        for (let j = i + 1; j < lines.length; j++) {
          const nextLine = lines[j].trim()
          if (nextLine.startsWith('> ')) {
            description += ' ' + nextLine.slice(2).trim()
            instructionsStartIndex = j + 1
          } else if (nextLine === '') {
            instructionsStartIndex = j + 1
            break
          } else {
            break
          }
        }
        break
      } else {
        break
      }
    }

    const instructions = lines.slice(instructionsStartIndex).join('\n')
    return { description, instructions }
  }

  private buildKiroMetaComment(data: Record<string, unknown>): string {
    const parts: string[] = []

    if (data.inclusion) {
      parts.push(`<!-- Kiro inclusion: ${data.inclusion} -->`)
    }

    if (Array.isArray(data.file_patterns) && data.file_patterns.length > 0) {
      parts.push(`<!-- file_patterns: ${data.file_patterns.join(', ')} -->`)
    }

    if (parts.length > 0) {
      return parts.join('\n') + '\n\n'
    }

    return ''
  }

  private removeKiroMetaComments(instructions: string): string {
    return instructions
      .replace(/<!-- Kiro inclusion: \w+ -->\n?/g, '')
      .replace(/<!-- file_patterns: [^>]+ -->\n?/g, '')
      .trim()
  }
}

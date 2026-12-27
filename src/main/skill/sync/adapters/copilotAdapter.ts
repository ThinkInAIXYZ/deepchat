import { parseSkillFrontmatter as matter } from '@/skill/frontmatter'
import { baseNameFromPath } from './markdown'
import { serializeFrontmatter } from './yamlFrontmatter'
import type {
  IFormatAdapter,
  CanonicalSkill,
  ParseContext,
  FormatCapabilities
} from '@shared/types/skillSync'

const COPILOT_TO_DEEPCHAT_TOOLS: Record<string, string> = {
  read: 'Read',
  edit: 'Edit',
  runCommands: 'Bash',
  'search/codebase': 'Grep',
  githubRepo: 'githubRepo',
  terminalLastCommand: 'terminalLastCommand'
}

const DEEPCHAT_TO_COPILOT_TOOLS: Record<string, string> = {
  Read: 'read',
  Edit: 'edit',
  Bash: 'runCommands',
  Grep: 'search/codebase',
  Glob: 'search/codebase'
}

export class CopilotAdapter implements IFormatAdapter {
  readonly id = 'copilot'
  readonly name = 'GitHub Copilot'

  parse(content: string, context: ParseContext): CanonicalSkill {
    const { data, content: body } = matter(content)

    const name = this.extractName(context)

    const description = typeof data.description === 'string' ? data.description : ''

    const allowedTools = this.mapCopilotTools(data.tools)

    const processedBody = this.processFileReferences(body)

    return {
      name,
      description,
      instructions: processedBody.trim(),
      allowedTools,
      model: data.model,
      source: {
        tool: this.id,
        originalPath: context.filePath,
        originalFormat: 'prompt-md'
      }
    }
  }

  serialize(skill: CanonicalSkill, _options?: Record<string, unknown>): string {
    const frontmatter: Record<string, unknown> = {}

    if (skill.description) {
      frontmatter.description = skill.description
    }

    frontmatter.agent = 'agent'

    if (skill.model) {
      frontmatter.model = skill.model
    }

    if (skill.allowedTools && skill.allowedTools.length > 0) {
      frontmatter.tools = this.mapDeepChatTools(skill.allowedTools)
    }

    let instructions = this.processSkillRootReferences(skill.instructions)

    if (skill.references && skill.references.length > 0) {
      instructions += '\n\n## References\n\n'
      for (const ref of skill.references) {
        instructions += `See #file:'${ref.relativePath}' for ${ref.name}\n`
      }
    }

    return serializeFrontmatter(frontmatter, 'copilot') + instructions.trim()
  }

  detect(content: string): boolean {
    if (!content.trim().startsWith('---')) {
      return false
    }

    try {
      const { data } = matter(content)

      const hasCopilotFields =
        data.agent === 'agent' ||
        Array.isArray(data.tools) ||
        (typeof data.description === 'string' && !data.name)

      return hasCopilotFields
    } catch {
      return false
    }
  }

  getCapabilities(): FormatCapabilities {
    return {
      hasFrontmatter: true,
      supportsName: false,
      supportsDescription: true,
      supportsTools: true,
      supportsModel: true,
      supportsSubfolders: false,
      supportsReferences: true,
      supportsScripts: false
    }
  }

  private extractName(context: ParseContext): string {
    const filename = baseNameFromPath(context.filePath)
    return filename.replace(/\.prompt\.md$/, '').replace(/\.md$/, '')
  }

  private mapCopilotTools(tools: unknown): string[] | undefined {
    if (!Array.isArray(tools)) {
      return undefined
    }

    const mapped: string[] = []
    for (const tool of tools) {
      if (typeof tool === 'string') {
        const deepChatTool = COPILOT_TO_DEEPCHAT_TOOLS[tool] || tool
        if (!mapped.includes(deepChatTool)) {
          mapped.push(deepChatTool)
        }
      }
    }

    return mapped.length > 0 ? mapped : undefined
  }

  private mapDeepChatTools(tools: string[]): string[] {
    const mapped: string[] = []
    for (const tool of tools) {
      const copilotTool = DEEPCHAT_TO_COPILOT_TOOLS[tool] || tool.toLowerCase()
      if (!mapped.includes(copilotTool)) {
        mapped.push(copilotTool)
      }
    }
    return mapped
  }

  private processFileReferences(content: string): string {
    return content.replace(/#file:'([^']+)'/g, (_, path) => {
      return `\${SKILL_ROOT}/references/${path}`
    })
  }

  private processSkillRootReferences(content: string): string {
    return content.replace(/\$\{SKILL_ROOT\}\/references\/([^\s]+)/g, (_, path) => {
      return `#file:'${path}'`
    })
  }
}

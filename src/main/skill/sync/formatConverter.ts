import * as fs from 'fs'
import * as path from 'path'
import type {
  CanonicalSkill,
  ParseContext,
  FormatCapabilities,
  SkillReference,
  SkillScript,
  ExternalToolConfig
} from '@shared/types/skillSync'
import { getAdapter, getAllAdapters } from './adapters'
import { EXTERNAL_TOOLS } from './toolScanner'
import {
  isFilenameSafe,
  isPathWithinBase,
  validateFileSize,
  MAX_SUBFOLDER_FILE_SIZE
} from './security'

export interface ConversionWarning {
  type: 'feature_loss' | 'format_change' | 'truncation' | 'incompatible'
  message: string
  field?: string
  suggestion?: string
}

export class FormatConverter {
  async parseExternal(
    content: string,
    context: ParseContext,
    options?: { includeSubfolders?: boolean }
  ): Promise<CanonicalSkill> {
    const adapter = getAdapter(context.toolId)
    if (!adapter) {
      throw new Error(`No adapter found for tool: ${context.toolId}`)
    }

    const skill = adapter.parse(content, context)

    if (options?.includeSubfolders && context.folderPath) {
      const capabilities = adapter.getCapabilities()

      if (capabilities.supportsReferences) {
        skill.references = await this.loadReferences(context.folderPath)
      }

      if (capabilities.supportsScripts) {
        skill.scripts = await this.loadScripts(context.folderPath)
      }
    }

    return skill
  }

  serializeToExternal(
    skill: CanonicalSkill,
    targetToolId: string,
    options?: Record<string, unknown>
  ): string {
    const adapter = getAdapter(targetToolId)
    if (!adapter) {
      throw new Error(`No adapter found for tool: ${targetToolId}`)
    }

    return adapter.serialize(skill, options)
  }

  serializeToSkillMd(skill: CanonicalSkill, options?: Record<string, unknown>): string {
    const adapter = getAdapter('claude-code')
    if (!adapter) {
      throw new Error('Claude Code adapter not found')
    }

    return adapter.serialize(skill, options)
  }

  getConversionWarnings(skill: CanonicalSkill, targetToolId: string): ConversionWarning[] {
    const warnings: ConversionWarning[] = []
    const targetTool = EXTERNAL_TOOLS.find((t) => t.id === targetToolId)

    if (!targetTool) {
      warnings.push({
        type: 'incompatible',
        message: `Unknown target tool: ${targetToolId}`
      })
      return warnings
    }

    const capabilities = targetTool.capabilities

    if (skill.allowedTools && skill.allowedTools.length > 0 && !capabilities.supportsTools) {
      warnings.push({
        type: 'feature_loss',
        message: `Tool restrictions will be lost (${targetTool.name} does not support tool restrictions)`,
        field: 'allowedTools',
        suggestion: 'Consider adding tool restrictions as a note in the instructions'
      })
    }

    if (skill.model && !capabilities.supportsModel) {
      warnings.push({
        type: 'feature_loss',
        message: `Model specification will be lost (${targetTool.name} does not support model field)`,
        field: 'model',
        suggestion: 'Consider adding model preference as a note in the instructions'
      })
    }

    if (skill.references && skill.references.length > 0 && !capabilities.supportsReferences) {
      warnings.push({
        type: 'feature_loss',
        message: `${skill.references.length} reference file(s) will not be included`,
        field: 'references',
        suggestion: 'Reference contents may be inlined into the instructions'
      })
    }

    if (skill.scripts && skill.scripts.length > 0 && !capabilities.supportsScripts) {
      warnings.push({
        type: 'feature_loss',
        message: `${skill.scripts.length} script file(s) will not be included`,
        field: 'scripts',
        suggestion: 'Scripts cannot be exported to this format'
      })
    }

    if (capabilities.supportsSubfolders === false && (skill.references || skill.scripts)) {
      if (!warnings.some((w) => w.field === 'references' || w.field === 'scripts')) {
        warnings.push({
          type: 'format_change',
          message: `Subfolder structure will be flattened (${targetTool.name} uses single-file format)`,
          suggestion: 'All content will be in a single file'
        })
      }
    }

    if (skill.tags && skill.tags.length > 0) {
      const adapter = getAdapter(targetToolId)
      if (adapter) {
        const adapterCaps = adapter.getCapabilities()
        if (!adapterCaps.hasFrontmatter) {
          warnings.push({
            type: 'feature_loss',
            message: 'Tags will be lost (target format does not support metadata)',
            field: 'tags'
          })
        }
      }
    }

    return warnings
  }

  autoDetectAndParse(
    content: string,
    context: Omit<ParseContext, 'toolId'>
  ): CanonicalSkill | null {
    for (const adapter of getAllAdapters()) {
      if (adapter.detect(content)) {
        return adapter.parse(content, { ...context, toolId: adapter.id })
      }
    }
    return null
  }

  getToolCapabilities(toolId: string): FormatCapabilities | null {
    const adapter = getAdapter(toolId)
    if (adapter) {
      return adapter.getCapabilities()
    }

    const tool = EXTERNAL_TOOLS.find((t) => t.id === toolId)
    if (tool) {
      return tool.capabilities
    }

    return null
  }

  getToolConfig(toolId: string): ExternalToolConfig | undefined {
    return EXTERNAL_TOOLS.find((t) => t.id === toolId)
  }

  private async loadReferences(folderPath: string): Promise<SkillReference[]> {
    const referencesDir = path.join(folderPath, 'references')
    return this.loadSubfolderFiles(referencesDir, 'references')
  }

  private async loadScripts(folderPath: string): Promise<SkillScript[]> {
    const scriptsDir = path.join(folderPath, 'scripts')
    return this.loadSubfolderFiles(scriptsDir, 'scripts')
  }

  private async loadSubfolderFiles(
    dirPath: string,
    subfolderName: string
  ): Promise<Array<{ name: string; content: string; relativePath: string }>> {
    const files: Array<{ name: string; content: string; relativePath: string }> = []

    try {
      const stats = await fs.promises.stat(dirPath)
      if (!stats.isDirectory()) {
        return files
      }

      const entries = await fs.promises.readdir(dirPath, { withFileTypes: true })

      for (const entry of entries) {
        if (!entry.isFile()) {
          continue
        }

        if (!isFilenameSafe(entry.name)) {
          console.warn(`Skipping file with unsafe name: ${entry.name}`)
          continue
        }

        const filePath = path.join(dirPath, entry.name)

        if (!isPathWithinBase(filePath, dirPath)) {
          console.warn(`Skipping file outside allowed directory: ${filePath}`)
          continue
        }

        const sizeResult = await validateFileSize(filePath, MAX_SUBFOLDER_FILE_SIZE)
        if (!sizeResult.valid) {
          console.warn(`Skipping oversized file ${filePath}: ${sizeResult.error}`)
          continue
        }

        const content = await fs.promises.readFile(filePath, 'utf-8')

        files.push({
          name: entry.name,
          content,
          relativePath: path.join(subfolderName, entry.name)
        })
      }
    } catch {}

    return files
  }
}

export const formatConverter = new FormatConverter()

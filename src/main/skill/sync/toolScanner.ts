import * as fs from 'fs'
import * as path from 'path'
import { homedir } from 'os'
import type {
  ExternalToolConfig,
  ExternalSkillInfo,
  ScanResult,
  FormatCapabilities
} from '@shared/types/skillSync'
import { resolveSafePath, isFilenameSafe, validateFileSize, MAX_FILE_SIZE } from './security'

const FRONTMATTER_CAPABILITIES: FormatCapabilities = {
  hasFrontmatter: true,
  supportsName: true,
  supportsDescription: true,
  supportsTools: true,
  supportsModel: true,
  supportsSubfolders: false,
  supportsReferences: false,
  supportsScripts: false
}

const MARKDOWN_ONLY_CAPABILITIES: FormatCapabilities = {
  hasFrontmatter: false,
  supportsName: true,
  supportsDescription: true,
  supportsTools: false,
  supportsModel: false,
  supportsSubfolders: false,
  supportsReferences: false,
  supportsScripts: false
}

function skillFolder(id: string, name: string, skillsDir: string, format = id): ExternalToolConfig {
  return {
    id,
    name,
    skillsDir,
    filePattern: '*/SKILL.md',
    format,
    capabilities: {
      ...FRONTMATTER_CAPABILITIES,
      supportsSubfolders: true,
      supportsReferences: true,
      supportsScripts: true
    }
  }
}

export const EXTERNAL_TOOLS: ExternalToolConfig[] = [
  skillFolder('agents', 'Agents', '~/.agents/skills/'),
  skillFolder('claude-code', 'Claude Code', '~/.claude/skills/'),
  skillFolder('codex', 'OpenAI Codex', '~/.codex/skills/'),
  skillFolder('cursor', 'Cursor', '~/.cursor/skills/'),
  {
    ...skillFolder('cursor-project', 'Cursor (Project)', '.cursor/skills/', 'cursor'),
    isProjectLevel: true
  },
  {
    id: 'windsurf',
    name: 'Windsurf',
    skillsDir: '.windsurf/rules/',
    filePattern: '*.md',
    format: 'windsurf',
    capabilities: MARKDOWN_ONLY_CAPABILITIES,
    isProjectLevel: true
  },
  {
    id: 'copilot',
    name: 'GitHub Copilot',
    skillsDir: '.github/prompts/',
    filePattern: '*.prompt.md',
    format: 'copilot',
    capabilities: FRONTMATTER_CAPABILITIES,
    isProjectLevel: true
  },
  {
    id: 'kiro',
    name: 'Kiro',
    skillsDir: '.kiro/steering/',
    filePattern: '*.md',
    format: 'kiro',
    capabilities: {
      ...FRONTMATTER_CAPABILITIES,
      supportsModel: false
    },
    isProjectLevel: true
  },
  {
    id: 'antigravity',
    name: 'Antigravity',
    skillsDir: '.agent/workflows/',
    filePattern: '*.md',
    format: 'antigravity',
    capabilities: FRONTMATTER_CAPABILITIES,
    isProjectLevel: true
  },
  skillFolder('opencode', 'OpenCode', '~/.opencode/skills/'),
  skillFolder('goose', 'Goose', '~/.config/goose/skills/'),
  skillFolder('kilocode', 'Kilo Code', '~/.kilocode/skills/'),
  skillFolder('copilot-user', 'GitHub Copilot (User)', '~/.copilot/skills/')
]

export function expandPath(inputPath: string): string {
  if (inputPath.startsWith('~/')) {
    return path.join(homedir(), inputPath.slice(2))
  }
  return inputPath
}

export function isPathSafe(targetPath: string, baseDir: string): boolean {
  const safePath = resolveSafePath(targetPath, baseDir)
  if (safePath !== null) {
    return true
  }

  const normalizedTarget = path.normalize(path.resolve(baseDir, targetPath))
  const normalizedBase = path.normalize(path.resolve(baseDir))

  const baseWithSep = normalizedBase.endsWith(path.sep)
    ? normalizedBase
    : `${normalizedBase}${path.sep}`
  return normalizedTarget === normalizedBase || normalizedTarget.startsWith(baseWithSep)
}

export function resolveSkillsDir(tool: ExternalToolConfig, projectRoot?: string): string {
  if (tool.isProjectLevel) {
    if (!projectRoot) {
      throw new Error(`Project root required for project-level tool: ${tool.id}`)
    }
    return path.resolve(projectRoot, tool.skillsDir)
  }
  return expandPath(tool.skillsDir)
}

export class ToolScanner {
  private toolRegistry: Map<string, ExternalToolConfig>

  constructor(tools: ExternalToolConfig[] = EXTERNAL_TOOLS) {
    this.toolRegistry = new Map()
    for (const tool of tools) {
      this.toolRegistry.set(tool.id, tool)
    }
  }

  getTool(toolId: string): ExternalToolConfig | undefined {
    return this.toolRegistry.get(toolId)
  }

  getAllTools(): ExternalToolConfig[] {
    return Array.from(this.toolRegistry.values())
  }

  async isToolAvailable(toolId: string, projectRoot?: string): Promise<boolean> {
    const tool = this.toolRegistry.get(toolId)
    if (!tool) {
      return false
    }

    try {
      const skillsDir = resolveSkillsDir(tool, projectRoot)
      const stats = await fs.promises.stat(skillsDir)
      return stats.isDirectory()
    } catch {
      return false
    }
  }

  async scanTool(toolId: string, projectRoot?: string): Promise<ScanResult> {
    const tool = this.toolRegistry.get(toolId)
    if (!tool) {
      return {
        toolId,
        toolName: toolId,
        available: false,
        skillsDir: '',
        skills: [],
        error: `Unknown tool: ${toolId}`
      }
    }

    let skillsDir: string
    try {
      skillsDir = resolveSkillsDir(tool, projectRoot)
    } catch (error) {
      return {
        toolId: tool.id,
        toolName: tool.name,
        available: false,
        skillsDir: tool.skillsDir,
        skills: [],
        error: error instanceof Error ? error.message : String(error)
      }
    }

    try {
      const stats = await fs.promises.stat(skillsDir)
      if (!stats.isDirectory()) {
        return {
          toolId: tool.id,
          toolName: tool.name,
          available: false,
          skillsDir,
          skills: [],
          error: `Path is not a directory: ${skillsDir}`
        }
      }
    } catch {
      return {
        toolId: tool.id,
        toolName: tool.name,
        available: false,
        skillsDir,
        skills: []
      }
    }

    const skills = await this.scanDirectory(skillsDir, tool)

    return {
      toolId: tool.id,
      toolName: tool.name,
      available: true,
      skillsDir,
      skills
    }
  }

  async scanExternalTools(projectRoot?: string): Promise<ScanResult[]> {
    const results: ScanResult[] = []

    for (const tool of this.toolRegistry.values()) {
      if (tool.isProjectLevel && !projectRoot) {
        continue
      }

      const result = await this.scanTool(tool.id, projectRoot)
      results.push(result)
    }

    return results
  }

  private async scanDirectory(
    skillsDir: string,
    tool: ExternalToolConfig
  ): Promise<ExternalSkillInfo[]> {
    const skills: ExternalSkillInfo[] = []

    try {
      if (tool.filePattern.includes('/')) {
        skills.push(...(await this.scanSubdirectories(skillsDir, tool)))
      } else {
        skills.push(...(await this.scanFiles(skillsDir, tool)))
      }
    } catch (error) {
      console.error(`Error scanning directory ${skillsDir}:`, error)
    }

    return skills
  }

  private async scanSubdirectories(
    skillsDir: string,
    tool: ExternalToolConfig
  ): Promise<ExternalSkillInfo[]> {
    const skills: ExternalSkillInfo[] = []
    const fileName = tool.filePattern.split('/').pop() || 'SKILL.md'

    try {
      const entries = await fs.promises.readdir(skillsDir, { withFileTypes: true })

      for (const entry of entries) {
        if (!entry.isDirectory()) {
          continue
        }

        if (!isFilenameSafe(entry.name)) {
          continue
        }

        if (!isPathSafe(entry.name, skillsDir)) {
          continue
        }

        const subDir = path.join(skillsDir, entry.name)
        const skillFile = path.join(subDir, fileName)

        try {
          const stats = await fs.promises.stat(skillFile)
          if (stats.isFile()) {
            const skillInfo = await this.extractSkillInfo(skillFile, subDir, tool)
            if (skillInfo) {
              skills.push(skillInfo)
            }
          }
        } catch {}
      }
    } catch (error) {
      console.error(`Error scanning subdirectories in ${skillsDir}:`, error)
    }

    return skills
  }

  private async scanFiles(
    skillsDir: string,
    tool: ExternalToolConfig
  ): Promise<ExternalSkillInfo[]> {
    const skills: ExternalSkillInfo[] = []

    try {
      const entries = await fs.promises.readdir(skillsDir, { withFileTypes: true })

      for (const entry of entries) {
        if (!entry.isFile()) {
          continue
        }

        if (!this.matchesPattern(entry.name, tool.filePattern)) {
          continue
        }

        if (!isFilenameSafe(entry.name)) {
          continue
        }

        if (!isPathSafe(entry.name, skillsDir)) {
          continue
        }

        const filePath = path.join(skillsDir, entry.name)
        const skillInfo = await this.extractSkillInfo(filePath, skillsDir, tool)
        if (skillInfo) {
          skills.push(skillInfo)
        }
      }
    } catch (error) {
      console.error(`Error scanning files in ${skillsDir}:`, error)
    }

    return skills
  }

  private async extractSkillInfo(
    filePath: string,
    folderPath: string,
    tool: ExternalToolConfig
  ): Promise<ExternalSkillInfo | null> {
    try {
      const safeFilePath = resolveSafePath(filePath, folderPath)
      if (safeFilePath === null) {
        return null
      }

      const sizeResult = await validateFileSize(safeFilePath, MAX_FILE_SIZE)
      if (!sizeResult.valid) {
        console.warn(`Skipping oversized file ${filePath}: ${sizeResult.error}`)
        return null
      }

      const content = await fs.promises.readFile(safeFilePath, 'utf-8')
      const stats = await fs.promises.stat(safeFilePath)

      let name: string
      if (tool.filePattern.includes('/')) {
        name = path.basename(folderPath)
      } else {
        name = this.extractNameFromFile(path.basename(filePath), tool.filePattern)
      }

      const description = this.extractDescription(content, tool)

      return {
        name,
        description,
        path: tool.filePattern.includes('/') ? folderPath : filePath,
        format: tool.format,
        lastModified: stats.mtime
      }
    } catch (error) {
      console.error(`Error extracting skill info from ${filePath}:`, error)
      return null
    }
  }

  private extractNameFromFile(filename: string, pattern: string): string {
    if (pattern === '*.prompt.md') {
      return filename.replace(/\.prompt\.md$/, '')
    }
    return filename.replace(/\.md$/, '')
  }

  private extractDescription(content: string, tool: ExternalToolConfig): string | undefined {
    if (tool.capabilities.hasFrontmatter) {
      const frontmatterMatch = content.match(/^\uFEFF?---\r?\n([\s\S]*?)\r?\n---/)
      if (frontmatterMatch) {
        const descriptionMatch = frontmatterMatch[1].match(/description:\s*["']?([^\n"']+)["']?/)
        if (descriptionMatch) {
          return descriptionMatch[1].trim()
        }
      }
    }

    const lines = content.split('\n')
    let foundTitle = false
    for (const line of lines) {
      const trimmed = line.trim()
      if (trimmed.startsWith('#')) {
        foundTitle = true
        continue
      }
      if (foundTitle && trimmed && !trimmed.startsWith('---')) {
        return trimmed.length > 200 ? trimmed.slice(0, 200) + '...' : trimmed
      }
    }

    return undefined
  }

  private getPatternExtension(pattern: string): string {
    const match = pattern.match(/\*(\.[a-z.]+)$/)
    return match ? match[1] : '.md'
  }

  private matchesPattern(filename: string, pattern: string): boolean {
    if (pattern === '*.md') {
      return filename.endsWith('.md')
    }
    if (pattern === '*.prompt.md') {
      return filename.endsWith('.prompt.md')
    }
    const extension = this.getPatternExtension(pattern)
    return filename.endsWith(extension)
  }
}

export const toolScanner = new ToolScanner()

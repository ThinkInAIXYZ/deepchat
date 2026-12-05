export interface SkillReference {
  name: string
  content: string
  relativePath: string
}

export interface SkillScript {
  name: string
  content: string
  relativePath: string
}

export interface SkillSource {
  tool: string
  originalPath: string
  originalFormat: string
}

export interface CanonicalSkill {
  name: string
  description: string

  instructions: string

  allowedTools?: string[]
  model?: string
  tags?: string[]

  references?: SkillReference[]
  scripts?: SkillScript[]

  source?: SkillSource
}

export interface FormatCapabilities {
  hasFrontmatter: boolean
  supportsName: boolean
  supportsDescription: boolean
  supportsTools: boolean
  supportsModel: boolean
  supportsSubfolders: boolean
  supportsReferences: boolean
  supportsScripts: boolean
}

export interface ExternalToolConfig {
  id: string
  name: string
  skillsDir: string
  filePattern: string
  format: string
  capabilities: FormatCapabilities
  isProjectLevel?: boolean
}

export interface ExternalSkillInfo {
  name: string
  description?: string
  path: string
  format: string
  lastModified: Date
}

export interface ScanResult {
  toolId: string
  toolName: string
  available: boolean
  skillsDir: string
  skills: ExternalSkillInfo[]
  error?: string
}

export interface SkillDetail {
  name: string
  description: string
  sourcePath: string
  markdown: string
  mutable: boolean
}

export enum ConflictStrategy {
  SKIP = 'skip',
  OVERWRITE = 'overwrite',
  RENAME = 'rename',
  MERGE = 'merge'
}

export interface ImportPreview {
  skill: CanonicalSkill
  source: ExternalSkillInfo
  conflict?: {
    existingSkillName: string
    strategy: ConflictStrategy
  }
  warnings: string[]
}

export type KiroInclusionMode = 'always' | 'conditional' | 'on-demand'

export interface KiroExportOptions {
  inclusion?: KiroInclusionMode
  filePatterns?: string[]
}

export interface ParseContext {
  toolId: string
  filePath: string
  folderPath?: string
}

export interface IFormatAdapter {
  readonly id: string
  readonly name: string

  parse(content: string, context: ParseContext): CanonicalSkill

  serialize(skill: CanonicalSkill, options?: Record<string, unknown>): string

  detect(content: string): boolean

  getCapabilities(): FormatCapabilities
}

export interface CachedSkillInfo {
  name: string
  lastModified: string
}

export interface CachedToolScan {
  toolId: string
  available: boolean
  skills: CachedSkillInfo[]
}

export interface ScanCache {
  timestamp: string
  tools: CachedToolScan[]
}

export interface NewDiscovery {
  toolId: string
  toolName: string
  newSkills: ExternalSkillInfo[]
}

export interface SkillSyncServicePort {
  initialize(): Promise<void>
  setProjectRoot(projectRoot: string): void

  scanExternalTools(): Promise<ScanResult[]>

  scanTool(toolId: string): Promise<ScanResult>

  getScanCache(): Promise<ScanCache | null>

  scanAndDetectNewDiscoveries(): Promise<NewDiscovery[]>

  getNewDiscoveries(): Promise<NewDiscovery[]>

  getToolsAndDiscoveries(): Promise<{ tools: ScanResult[]; discoveries: NewDiscovery[] }>

  acknowledgeDiscoveries(): Promise<void>

  previewImport(toolId: string, skillNames: string[]): Promise<ImportPreview[]>

  getRegisteredTools(): ExternalToolConfig[]

  isToolAvailable(toolId: string): Promise<boolean>
  destroy(): void
}

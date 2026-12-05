import * as fs from 'fs'
import * as path from 'path'
import { ConflictStrategy, type ExternalToolConfig } from '@shared/types/skillSync'
import { EXTERNAL_TOOLS } from './toolScanner'

export const MAX_FILE_SIZE = 10 * 1024 * 1024

export const MAX_SKILL_FOLDER_SIZE = 50 * 1024 * 1024

export const MAX_SUBFOLDER_FILE_SIZE = 5 * 1024 * 1024

const UNSAFE_NAME_CHARS = /[<>:"/\\|?*\x00-\x1f]/g

export function resolveSafePath(targetPath: string, baseDir: string): string | null {
  try {
    const absoluteTarget = path.isAbsolute(targetPath)
      ? path.resolve(targetPath)
      : path.resolve(baseDir, targetPath)
    const normalizedTarget = path.normalize(absoluteTarget)

    let realPath: string
    let realBaseDir: string

    try {
      realPath = fs.realpathSync(normalizedTarget)
      realBaseDir = fs.realpathSync(baseDir)
    } catch {
      const parentDir = path.dirname(normalizedTarget)
      try {
        const realParent = fs.realpathSync(parentDir)
        realBaseDir = fs.realpathSync(baseDir)
        const baseDirWithSep = realBaseDir.endsWith(path.sep)
          ? realBaseDir
          : `${realBaseDir}${path.sep}`
        if (realParent === realBaseDir || realParent.startsWith(baseDirWithSep)) {
          return normalizedTarget
        }
      } catch {
        return null
      }
      return null
    }

    const baseDirWithSep = realBaseDir.endsWith(path.sep)
      ? realBaseDir
      : `${realBaseDir}${path.sep}`

    if (realPath === realBaseDir || realPath.startsWith(baseDirWithSep)) {
      return realPath
    }

    return null
  } catch {
    return null
  }
}

function isSafePathSegment(value: string): boolean {
  return value !== '.' && value !== '..' && !/[/\\\x00-\x1f]/.test(value)
}

export function isFilenameSafe(filename: string): boolean {
  return Boolean(filename && filename.trim()) && isSafePathSegment(filename)
}

export function isPathWithinBase(targetPath: string, baseDir: string): boolean {
  return resolveSafePath(targetPath, baseDir) !== null
}

export async function validateFileSize(
  filePath: string,
  maxSize: number = MAX_FILE_SIZE
): Promise<{ valid: boolean; size: number; error?: string }> {
  try {
    const stats = await fs.promises.stat(filePath)

    if (!stats.isFile()) {
      return { valid: false, size: 0, error: 'Not a file' }
    }

    if (stats.size > maxSize) {
      return {
        valid: false,
        size: stats.size,
        error: `File too large: ${stats.size} bytes exceeds limit of ${maxSize} bytes`
      }
    }

    return { valid: true, size: stats.size }
  } catch (error) {
    return {
      valid: false,
      size: 0,
      error: error instanceof Error ? error.message : 'Failed to stat file'
    }
  }
}

export async function validateFolderSize(
  folderPath: string,
  maxSize: number = MAX_SKILL_FOLDER_SIZE
): Promise<{ valid: boolean; totalSize: number; error?: string }> {
  let totalSize = 0

  async function calculateSize(dirPath: string): Promise<void> {
    try {
      const entries = await fs.promises.readdir(dirPath, { withFileTypes: true })

      for (const entry of entries) {
        const fullPath = path.join(dirPath, entry.name)

        if (entry.isFile()) {
          const stats = await fs.promises.stat(fullPath)
          totalSize += stats.size

          if (totalSize > maxSize) {
            throw new Error('Size limit exceeded')
          }
        } else if (entry.isDirectory()) {
          await calculateSize(fullPath)
        }
      }
    } catch (error) {
      if (error instanceof Error && error.message === 'Size limit exceeded') {
        throw error
      }
    }
  }

  try {
    await calculateSize(folderPath)
    return { valid: true, totalSize }
  } catch (error) {
    if (error instanceof Error && error.message === 'Size limit exceeded') {
      return {
        valid: false,
        totalSize,
        error: `Folder too large: exceeds limit of ${maxSize} bytes`
      }
    }
    return { valid: true, totalSize }
  }
}

export async function checkReadPermission(targetPath: string): Promise<boolean> {
  try {
    await fs.promises.access(targetPath, fs.constants.R_OK)
    return true
  } catch {
    return false
  }
}

export async function checkWritePermission(targetPath: string): Promise<boolean> {
  try {
    await fs.promises.access(targetPath, fs.constants.W_OK)
    return true
  } catch {
    let currentDir = path.dirname(targetPath)
    const root = path.parse(currentDir).root

    while (currentDir !== root) {
      try {
        const stats = await fs.promises.stat(currentDir)
        if (stats.isDirectory()) {
          await fs.promises.access(currentDir, fs.constants.W_OK)
          return true
        }
      } catch {
        currentDir = path.dirname(currentDir)
        continue
      }
      return false
    }

    return false
  }
}

export async function isDirectoryAccessible(dirPath: string): Promise<boolean> {
  try {
    const stats = await fs.promises.stat(dirPath)
    if (!stats.isDirectory()) {
      return false
    }
    await fs.promises.access(dirPath, fs.constants.R_OK)
    return true
  } catch {
    return false
  }
}

export function isValidToolId(toolId: string): boolean {
  return EXTERNAL_TOOLS.some((t) => t.id === toolId)
}

export function getValidatedTool(toolId: string): ExternalToolConfig | null {
  if (!toolId || typeof toolId !== 'string') {
    return null
  }
  return EXTERNAL_TOOLS.find((t) => t.id === toolId) || null
}

export function isValidConflictStrategy(strategy: unknown): strategy is ConflictStrategy {
  return (
    strategy === ConflictStrategy.SKIP ||
    strategy === ConflictStrategy.OVERWRITE ||
    strategy === ConflictStrategy.RENAME
  )
}

export function sanitizeSkillName(name: string): string | null {
  if (!name || typeof name !== 'string') {
    return null
  }

  let sanitized = name.trim()

  if (!sanitized) {
    return null
  }

  sanitized = sanitized.replace(UNSAFE_NAME_CHARS, '-')

  sanitized = sanitized.replace(/-+/g, '-')

  sanitized = sanitized.replace(/^-+|-+$/g, '')

  if (!sanitized || /^\.+$/.test(sanitized)) {
    return null
  }

  if (sanitized.length > 100) {
    sanitized = sanitized.slice(0, 100)
  }

  return sanitized
}

export function isValidSkillName(name: string): boolean {
  if (!name || typeof name !== 'string') {
    return false
  }

  const trimmed = name.trim()

  return trimmed.length > 0 && trimmed.length <= 100 && isSafePathSegment(trimmed)
}

export function isValidUtf8(content: string): boolean {
  try {
    return !content.includes('\uFFFD')
  } catch {
    return false
  }
}

export function hasBOM(content: string): boolean {
  return content.charCodeAt(0) === 0xfeff
}

export function stripBOM(content: string): string {
  if (hasBOM(content)) {
    return content.slice(1)
  }
  return content
}

export interface SecurityCheckResult {
  valid: boolean
  errors: string[]
  warnings: string[]
}

export async function validateImportOperation(
  sourcePath: string,
  toolId: string,
  skillName: string,
  baseDir: string
): Promise<SecurityCheckResult> {
  const result: SecurityCheckResult = {
    valid: true,
    errors: [],
    warnings: []
  }

  if (!isValidToolId(toolId)) {
    result.valid = false
    result.errors.push(`Invalid tool ID: ${toolId}`)
  }

  if (!isValidSkillName(skillName)) {
    result.valid = false
    result.errors.push(`Invalid skill name: ${skillName}`)
  }

  if (!isPathWithinBase(sourcePath, baseDir)) {
    result.valid = false
    result.errors.push(`Source path escapes allowed directory: ${sourcePath}`)
  }

  if (!(await checkReadPermission(sourcePath))) {
    result.valid = false
    result.errors.push(`No read permission for: ${sourcePath}`)
  }

  try {
    const stats = await fs.promises.stat(sourcePath)
    if (stats.isFile()) {
      const sizeResult = await validateFileSize(sourcePath)
      if (!sizeResult.valid) {
        result.valid = false
        result.errors.push(sizeResult.error || 'File too large')
      }
    } else if (stats.isDirectory()) {
      const folderResult = await validateFolderSize(sourcePath)
      if (!folderResult.valid) {
        result.valid = false
        result.errors.push(folderResult.error || 'Folder too large')
      }
    }
  } catch (error) {
    result.valid = false
    result.errors.push(
      `Cannot access source: ${error instanceof Error ? error.message : 'Unknown error'}`
    )
  }

  return result
}

export async function validateExportOperation(
  targetPath: string,
  toolId: string,
  skillName: string,
  baseDir: string
): Promise<SecurityCheckResult> {
  const result: SecurityCheckResult = {
    valid: true,
    errors: [],
    warnings: []
  }

  if (!isValidToolId(toolId)) {
    result.valid = false
    result.errors.push(`Invalid tool ID: ${toolId}`)
  }

  if (!isValidSkillName(skillName)) {
    result.valid = false
    result.errors.push(`Invalid skill name: ${skillName}`)
  }

  if (!isPathWithinBase(targetPath, baseDir)) {
    result.valid = false
    result.errors.push(`Target path escapes allowed directory: ${targetPath}`)
  }

  if (!(await checkWritePermission(targetPath))) {
    result.valid = false
    result.errors.push(`No write permission for: ${targetPath}`)
  }

  return result
}

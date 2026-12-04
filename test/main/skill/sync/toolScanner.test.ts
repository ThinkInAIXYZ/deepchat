/**
 * ToolScanner Unit Tests
 */
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import * as fs from 'fs'
import * as path from 'path'
import { homedir } from 'os'
import {
  ToolScanner,
  EXTERNAL_TOOLS,
  expandPath,
  isPathSafe,
  resolveSkillsDir
} from '../../../../src/main/skill/sync/toolScanner'

// Mock fs module
vi.mock('fs', () => ({
  promises: {
    stat: vi.fn(),
    readdir: vi.fn(),
    readFile: vi.fn()
  },
  realpathSync: vi.fn()
}))

// Mock security module to avoid complex fs interactions in unit tests
vi.mock('../../../../src/main/skill/sync/security', () => ({
  resolveSafePath: vi.fn((target, base) => {
    // Simple mock: return null for paths with ../ or paths outside base
    if (target.includes('..')) return null
    const resolved = path.resolve(base, target)
    const basePath = path.resolve(base)
    // Check if resolved path is within base (with proper separator handling)
    const baseWithSep = basePath.endsWith(path.sep) ? basePath : `${basePath}${path.sep}`
    if (resolved === basePath || resolved.startsWith(baseWithSep)) {
      return resolved
    }
    return null
  }),
  isFilenameSafe: vi.fn((name) => {
    return name && !name.includes('/') && !name.includes('\\') && name !== '.' && name !== '..'
  }),
  validateFileSize: vi.fn().mockResolvedValue({ valid: true, size: 1024 }),
  MAX_FILE_SIZE: 10 * 1024 * 1024
}))

describe('ToolScanner', () => {
  const scanner = new ToolScanner()

  beforeEach(() => {
    vi.clearAllMocks()
  })

  describe('EXTERNAL_TOOLS configuration', () => {
    it('should have generic Agents tool configured', () => {
      const agents = EXTERNAL_TOOLS.find((t) => t.id === 'agents')
      expect(agents).toBeDefined()
      expect(agents?.name).toBe('Agents')
      expect(agents?.skillsDir).toBe('~/.agents/skills/')
      expect(agents?.filePattern).toBe('*/SKILL.md')
      expect(agents?.format).toBe('agents')
      expect(agents?.isProjectLevel).toBeUndefined()
      expect(agents?.capabilities.supportsSubfolders).toBe(true)
    })
  })

  describe('expandPath', () => {
    it('should expand tilde to home directory', () => {
      const result = expandPath('~/.claude/skills/')
      expect(result).toBe(path.join(homedir(), '.claude/skills/'))
    })
  })

  describe('isPathSafe', () => {
    it('should return false for path traversal attempts', () => {
      expect(isPathSafe('../outside', '/base')).toBe(false)
      expect(isPathSafe('subdir/../../outside', '/base')).toBe(false)
    })
  })

  describe('resolveSkillsDir', () => {
    it('should expand tilde for user-level tools', () => {
      const tool = EXTERNAL_TOOLS.find((t) => t.id === 'claude-code')!
      const result = resolveSkillsDir(tool)
      expect(result).toBe(path.join(homedir(), '.claude/skills/'))
    })

    it('should require project root for project-level tools', () => {
      const tool = EXTERNAL_TOOLS.find((t) => t.id === 'cursor-project')!
      expect(() => resolveSkillsDir(tool)).toThrow('Project root required')
    })
  })

  describe('getTool', () => {
    it('should return tool by id', () => {
      const tool = scanner.getTool('claude-code')
      expect(tool).toBeDefined()
      expect(tool?.name).toBe('Claude Code')
    })
  })

  describe('getAllTools', () => {
    it('should return all registered tools', () => {
      const tools = scanner.getAllTools()
      expect(tools.length).toBe(EXTERNAL_TOOLS.length)
      expect(tools.some((t) => t.id === 'agents')).toBe(true)
      expect(tools.some((t) => t.id === 'claude-code')).toBe(true)
      expect(tools.some((t) => t.id === 'cursor')).toBe(true)
    })
  })

  describe('isToolAvailable', () => {
    it('should return true when skills directory exists', async () => {
      vi.mocked(fs.promises.stat).mockResolvedValueOnce({
        isDirectory: () => true
      } as fs.Stats)

      const result = await scanner.isToolAvailable('claude-code')
      expect(result).toBe(true)
    })
  })

  describe('scanTool', () => {
    it('should require project root for project-level tools', async () => {
      const result = await scanner.scanTool('cursor-project')
      expect(result.available).toBe(false)
      expect(result.error).toContain('Project root required')
    })
  })

  describe('scanExternalTools', () => {
    it('should skip project-level tools when no project root provided', async () => {
      // Mock all user-level tools as unavailable
      vi.mocked(fs.promises.stat).mockRejectedValue(new Error('ENOENT'))

      const results = await scanner.scanExternalTools()

      // Should only include user-level tools
      const toolIds = results.map((r) => r.toolId)
      expect(toolIds).toContain('agents')
      expect(toolIds).toContain('claude-code')
      expect(toolIds).toContain('cursor') // cursor is now user-level
      expect(toolIds).not.toContain('cursor-project') // cursor-project is project-level
      expect(toolIds).not.toContain('windsurf')
    })
  })

  // ============================================================================
  // Security Tests
  // ============================================================================

  describe('Security - Path Traversal Prevention', () => {
    it('should reject directory names with path traversal', async () => {
      const skillsDir = path.join(homedir(), '.claude/skills/')

      // Mock directory exists
      vi.mocked(fs.promises.stat).mockResolvedValueOnce({
        isDirectory: () => true
      } as fs.Stats)

      // Mock readdir with malicious directory name
      vi.mocked(fs.promises.readdir).mockResolvedValueOnce([
        { name: '../../../etc', isDirectory: () => true, isFile: () => false }
      ] as unknown as fs.Dirent[])

      const result = await scanner.scanTool('claude-code')

      // Should not include the malicious directory
      expect(result.skills).toHaveLength(0)
    })

    it('should reject files with path traversal in names', async () => {
      const skillsDir = '/project/.cursor/skills/'

      vi.mocked(fs.promises.stat).mockResolvedValueOnce({
        isDirectory: () => true
      } as fs.Stats)

      vi.mocked(fs.promises.readdir).mockResolvedValueOnce([
        { name: '../../../etc/passwd.md', isFile: () => true, isDirectory: () => false }
      ] as unknown as fs.Dirent[])

      const result = await scanner.scanTool('cursor-project', '/project')

      expect(result.skills).toHaveLength(0)
    })

    it('should handle relative paths safely in isPathSafe', () => {
      expect(isPathSafe('safe-dir', '/base')).toBe(true)
      expect(isPathSafe('../outside', '/base')).toBe(false)
      expect(isPathSafe('subdir/../../outside', '/base')).toBe(false)
    })
  })

  describe('Security - Filename Validation', () => {
    it('should skip files with unsafe names during scanning', async () => {
      vi.mocked(fs.promises.stat).mockResolvedValueOnce({
        isDirectory: () => true
      } as fs.Stats)

      vi.mocked(fs.promises.readdir).mockResolvedValueOnce([
        { name: 'valid-skill', isDirectory: () => true, isFile: () => false },
        { name: '.', isDirectory: () => true, isFile: () => false },
        { name: '..', isDirectory: () => true, isFile: () => false }
      ] as unknown as fs.Dirent[])

      // Mock the valid skill
      vi.mocked(fs.promises.stat).mockResolvedValueOnce({
        isFile: () => true,
        mtime: new Date()
      } as fs.Stats)
      vi.mocked(fs.promises.readFile).mockResolvedValueOnce('---\nname: valid\n---\n# Content')
      vi.mocked(fs.promises.stat).mockResolvedValueOnce({
        mtime: new Date()
      } as fs.Stats)

      const result = await scanner.scanTool('claude-code')

      // Should only include valid-skill
      expect(result.skills.length).toBeLessThanOrEqual(1)
    })
  })

  describe('Security - File Size Validation', () => {
    it('should skip oversized files during scanning', async () => {
      const { validateFileSize } = await import('../../../../src/main/skill/sync/security')

      vi.mocked(fs.promises.stat).mockResolvedValueOnce({
        isDirectory: () => true
      } as fs.Stats)

      vi.mocked(fs.promises.readdir).mockResolvedValueOnce([
        { name: 'large-skill', isDirectory: () => true, isFile: () => false }
      ] as unknown as fs.Dirent[])

      // Mock SKILL.md file exists
      vi.mocked(fs.promises.stat).mockResolvedValueOnce({
        isFile: () => true
      } as fs.Stats)

      // Mock oversized file
      vi.mocked(validateFileSize).mockResolvedValueOnce({
        valid: false,
        size: 15 * 1024 * 1024,
        error: 'File too large'
      })

      const result = await scanner.scanTool('claude-code')

      // Should skip the oversized skill
      expect(result.skills).toHaveLength(0)
    })
  })
})

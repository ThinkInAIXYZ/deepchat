import { randomUUID } from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'

export const OBSIDIAN_VAULT_PATH_SETTING_KEY = 'obsidianVaultPath'

const MAX_NOTE_BASENAME_UTF8_BYTES = 200
const MAX_COLLISION_ATTEMPTS = 1000
const WINDOWS_RESERVED_BASENAME_RE = /^(?:con|prn|aux|nul|(?:com|lpt)[1-9\u00b9\u00b2\u00b3])$/i
// Strip characters disallowed across Windows/macOS/Linux filesystems and Obsidian links.
const INVALID_FILENAME_CHARS_RE = /[<>:"/\\|?*]/g

function stripControlChars(value: string): string {
  let result = ''
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index)
    result += code < 0x20 || code === 0x7f ? ' ' : value[index]
  }
  return result
}

function truncateUtf8ByCodePoints(value: string, maxBytes: number): string {
  let bytes = 0
  let result = ''
  for (const char of value) {
    const charBytes = Buffer.byteLength(char, 'utf8')
    if (bytes + charBytes > maxBytes) {
      break
    }
    result += char
    bytes += charBytes
  }
  return result
}

function isWindowsReservedName(basename: string): boolean {
  const firstSegment = basename.split('.')[0]?.trim() ?? ''
  return WINDOWS_RESERVED_BASENAME_RE.test(firstSegment)
}

export async function isExistingDirectory(dirPath: string): Promise<boolean> {
  try {
    const stat = await fs.promises.stat(dirPath)
    return stat.isDirectory()
  } catch {
    return false
  }
}

export function sanitizeObsidianNoteName(
  title: string | undefined,
  fallbackFilename: string
): string {
  const fallbackBase = path.parse(fallbackFilename).name || 'deepchat-export'
  const raw = stripControlChars(title ?? '')
    .replace(INVALID_FILENAME_CHARS_RE, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/\.md$/i, '')
    .replace(/^\.+|\.+$/g, '')
    .trim()

  const truncated = truncateUtf8ByCodePoints(raw, MAX_NOTE_BASENAME_UTF8_BYTES).replace(
    /[\s.]+$/g,
    ''
  )
  if (!truncated || isWindowsReservedName(truncated)) {
    return fallbackBase
  }
  return truncated
}

async function writeExclusiveFile(filePath: string, content: string): Promise<boolean> {
  let handle: fs.promises.FileHandle | null = null
  try {
    handle = await fs.promises.open(filePath, 'wx')
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'EEXIST') {
      return false
    }
    throw error
  }

  try {
    await handle.writeFile(content, 'utf8')
    return true
  } catch (error) {
    await handle.close().catch(() => undefined)
    handle = null
    await fs.promises.unlink(filePath).catch(() => undefined)
    throw error
  } finally {
    if (handle) {
      await handle.close()
    }
  }
}

export async function writeUniqueMarkdownNote(
  vaultDir: string,
  baseName: string,
  content: string
): Promise<{ filename: string; filePath: string }> {
  const resolvedVault = path.resolve(vaultDir)

  for (let attempt = 1; attempt <= MAX_COLLISION_ATTEMPTS; attempt += 1) {
    const filename = attempt === 1 ? `${baseName}.md` : `${baseName} (${attempt}).md`
    const filePath = path.join(resolvedVault, filename)
    if (path.dirname(filePath) !== resolvedVault) {
      throw new Error('Invalid Obsidian note filename')
    }
    if (await writeExclusiveFile(filePath, content)) {
      return { filename, filePath }
    }
  }

  const fallbackFilename = `${baseName} (${Date.now()}-${randomUUID().slice(0, 8)}).md`
  const fallbackPath = path.join(resolvedVault, fallbackFilename)
  if (path.dirname(fallbackPath) !== resolvedVault) {
    throw new Error('Invalid Obsidian note filename')
  }
  if (await writeExclusiveFile(fallbackPath, content)) {
    return { filename: fallbackFilename, filePath: fallbackPath }
  }
  throw new Error('Could not allocate a unique filename in the Obsidian vault')
}

import fs from 'fs'
import path from 'path'

function isFullyQualifiedWindowsPath(value: string): boolean {
  const plain = value
    .replaceAll('/', '\\')
    .replace(/^\\\\\?\\UNC\\/i, '\\\\')
    .replace(/^\\\\\?\\(?=[a-z]:\\)/i, '')
  // A single leading separator is relative to the current drive.
  return /^[a-z]:\\/i.test(plain) || /^\\\\(?![?.]\\)[^\\]+\\[^\\]+(?:\\|$)/.test(plain)
}

// Windows checks the child working directory before PATH for bare executable names.
export function resolveWindowsProgram(name: string, env = process.env): string {
  if (isFullyQualifiedWindowsPath(name)) return name
  const root = env.SystemRoot || env.windir || 'C:\\Windows'
  if (!/^[a-z]:[\\/]/i.test(root)) throw new Error('Invalid Windows system directory')
  if (name === 'cmd.exe') return path.win32.join(root, 'System32', name)
  if (name === 'powershell.exe') {
    return path.win32.join(root, 'System32', 'WindowsPowerShell', 'v1.0', name)
  }

  if (!/^[\w.-]+$/.test(name)) throw new Error('Expected an executable name or absolute path')
  const file = name.toLowerCase().endsWith('.exe') ? name : name + '.exe'
  for (const entry of (env.Path || env.PATH || '').split(';')) {
    const directory = entry.trim().replace(/^"(.*)"$/, '$1')
    if (!isFullyQualifiedWindowsPath(directory)) continue
    const candidate = path.win32.join(directory, file)
    try {
      if (fs.statSync(candidate, { throwIfNoEntry: false })?.isFile()) return candidate
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code
      if (!['EACCES', 'EPERM', 'ENOTDIR', 'ELOOP'].includes(code ?? '')) throw error
    }
  }
  throw new Error(`Executable not found on the Windows PATH: ${name}`)
}

const cwdErrorHint =
  'Update the session workspace to an existing folder before running shell tools. Node may report this as "spawn <shell> ENOENT" even when the shell exists.'

export function resolveUsableSpawnCwd(cwd: string): string {
  const normalizedCwd = path.resolve(cwd.trim() || process.cwd())

  if (!fs.existsSync(normalizedCwd)) {
    throw new Error(
      `Working directory does not exist or is not accessible: ${normalizedCwd}. ${cwdErrorHint}`
    )
  }

  const statSync = fs.statSync as ((targetPath: fs.PathLike) => fs.Stats) | undefined
  if (typeof statSync !== 'function') {
    return normalizedCwd
  }

  try {
    if (!statSync(normalizedCwd).isDirectory()) {
      throw new Error(`Working directory is not a directory: ${normalizedCwd}. ${cwdErrorHint}`)
    }
  } catch (error) {
    if (error instanceof Error && error.message.includes(cwdErrorHint)) {
      throw error
    }
    throw new Error(
      `Working directory is not accessible: ${normalizedCwd}. ${cwdErrorHint}`,
      error instanceof Error ? { cause: error } : undefined
    )
  }

  return normalizedCwd
}

export function describeSpawnFailure(
  error: Error,
  context: {
    shell: string
    cwd: string
  }
): string {
  const code =
    typeof (error as NodeJS.ErrnoException).code === 'string'
      ? ` ${(error as NodeJS.ErrnoException).code}`
      : ''
  const message = `Failed to spawn shell${code}: ${context.shell} (cwd: ${context.cwd}). ${error.message}`

  if ((error as NodeJS.ErrnoException).code === 'ENOENT') {
    return `${message}. If the shell path exists, the working directory may be missing or inaccessible.`
  }

  return message
}

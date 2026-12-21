import fs from 'fs'
import os from 'os'
import path from 'path'

function desktopEntryDirectories(): string[] {
  const dataHome = process.env.XDG_DATA_HOME || path.join(os.homedir(), '.local', 'share')
  const dataDirs = (process.env.XDG_DATA_DIRS || '/usr/local/share:/usr/share')
    .split(':')
    .filter(Boolean)
  return [dataHome, ...dataDirs].map((dir) => path.join(dir, 'applications'))
}

export function findDesktopEntry(desktopId: string): string | null {
  for (const dir of desktopEntryDirectories()) {
    const candidate = path.join(dir, desktopId)
    if (fs.existsSync(candidate)) {
      return candidate
    }
  }
  return null
}

export function readDesktopEntry(entryPath: string): string | null {
  try {
    return fs.readFileSync(entryPath, 'utf-8')
  } catch {
    return null
  }
}

export function desktopEntryAcceptsFiles(content: string): boolean {
  let inDesktopEntry = false

  for (const line of content.split(/\r?\n/)) {
    if (line.trim() === '[Desktop Entry]') {
      inDesktopEntry = true
      continue
    }
    if (inDesktopEntry && line.startsWith('[')) {
      break
    }
    if (inDesktopEntry && line.startsWith('Exec=')) {
      return /(^|[^%])%[fFuU]/.test(line.slice('Exec='.length))
    }
  }

  return false
}

export function readDesktopEntryIcon(content: string): string | undefined {
  const iconValue = content.match(/^Icon=(.*)$/m)?.[1]?.trim()
  if (!iconValue?.startsWith('/')) {
    return undefined
  }

  try {
    if (!fs.existsSync(iconValue)) {
      return undefined
    }
    const ext = path.extname(iconValue).toLowerCase()
    const mime =
      ext === '.svg'
        ? 'image/svg+xml'
        : ext === '.jpg' || ext === '.jpeg'
          ? 'image/jpeg'
          : ext === '.webp'
            ? 'image/webp'
            : ext === '.ico'
              ? 'image/x-icon'
              : 'image/png'
    const data = fs.readFileSync(iconValue)
    return data.length > 0 ? `data:${mime};base64,${data.toString('base64')}` : undefined
  } catch {
    return undefined
  }
}

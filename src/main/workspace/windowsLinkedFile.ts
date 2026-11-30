import fs from 'node:fs'
import { win32 } from 'node:path'

function normalizeWindowsNamespace(value: string): string {
  const plain = value.replace(/^\\\\\?\\UNC\\/i, '\\\\').replace(/^\\\\\?\\(?=[a-z]:\\)/i, '')
  if (/^(?:\\\\[?.]\\|\\\?\?\\)/.test(plain)) throw new Error('Unsupported Windows device path')
  return plain
}

// lstat does not follow the final component. Inspect parents in order so readlink can
// redirect the walk before a filesystem operation touches a different share.
export function resolveWindowsLinkedFile(
  candidate: string,
  registeredRoots: readonly string[]
): string | null {
  const roots = registeredRoots.map(normalizeWindowsNamespace)
  const canInspect = (target: string) =>
    !target.startsWith('\\\\') ||
    roots.some((root) => {
      const relative = win32.relative(root, target)
      return relative !== '..' && !relative.startsWith('..\\') && !win32.isAbsolute(relative)
    })

  let pending = win32.resolve(normalizeWindowsNamespace(candidate))
  for (let links = 0; links <= 40; links++) {
    if (!canInspect(pending)) return null
    const root = win32.parse(pending).root
    const parts = pending.slice(root.length).split('\\').filter(Boolean)
    let current = root
    let redirected = false
    for (const [index, part] of parts.entries()) {
      current = win32.join(current, part)
      if (fs.lstatSync(current).isSymbolicLink()) {
        const target = normalizeWindowsNamespace(fs.readlinkSync(current))
        pending = win32.resolve(win32.dirname(current), target, ...parts.slice(index + 1))
        redirected = true
        break
      }
    }
    if (!redirected) {
      const resolved = normalizeWindowsNamespace(fs.realpathSync(current))
      return canInspect(resolved) ? resolved : null
    }
  }
  return null
}

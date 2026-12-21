#!/usr/bin/env node
/**
 * Static dependency guard verifying that the Headless Core dependency closure
 * (rooted at `src/main/app/coreComposition.ts` and all non-shell `src/main` modules)
 * contains ZERO static or dynamic imports of `electron`, `electron-store`,
 * `@electron-toolkit/utils`, `electron-updater`, or `electron-window-state`.
 */
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const scriptDir = path.dirname(fileURLToPath(import.meta.url))
const repoRoot = path.resolve(scriptDir, '..')
const mainRoot = path.join(repoRoot, 'src', 'main')
const sharedRoot = path.join(repoRoot, 'src', 'shared')

const ALLOWED_ELECTRON_SHELL_PATHS = new Set([
  'src/main/host/electronHost.ts',
  'src/main/appMain.ts',
  'src/main/app/mainProcess.ts',
  'src/main/app/composition.ts',
  'src/main/app/splashWindow.ts',
  'src/main/app/clipboardIpc.ts',
  'src/main/app/rendererIpcSecurity.ts',
  'src/main/app/protocols.ts',
  'src/main/app/electronRoutes.ts',
  'src/main/notifications/electronWindowNotificationTargets.ts',
  'src/main/lib/scrollCapture.ts'
])

const ALLOWED_ELECTRON_SHELL_PREFIXES = ['src/main/desktop/']
const CORE_DESKTOP_ALLOWLIST = new Set([
  'src/main/desktop/settings.ts',
  'src/main/desktop/routes.ts',
  'src/main/desktop/dialog.ts',
  'src/main/desktop/fontSettings.ts',
  'src/main/desktop/sessionBinding.ts',
  'src/main/desktop/shortcutKeySettings.ts'
])

const FORBIDDEN_PACKAGES = new Set([
  'electron',
  'electron-store',
  '@electron-toolkit/utils',
  'electron-updater',
  'electron-window-state'
])

function walkTs(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      walkTs(full, out)
    } else if (entry.name.endsWith('.ts') && !entry.name.endsWith('.d.ts')) {
      out.push(full)
    }
  }
  return out
}

function extractSpecifiers(source) {
  const specs = []
  // Ignore type-only imports (`import type ... from ...`) for runtime closure check,
  // while still catching regular imports, re-exports, dynamic imports, and require().
  const importRe =
    /(?:^|\n)\s*(?:import|export)\s+(?!type\b)[\s\S]*?\bfrom\s+['"]([^'"]+)['"]|(?:^|\n)\s*import\s+['"]([^'"]+)['"]|\bimport\(\s*['"]([^'"]+)['"]\s*\)|\brequire\(\s*['"]([^'"]+)['"]\s*\)/g
  let match
  while ((match = importRe.exec(source)) !== null) {
    const spec = match[1] || match[2] || match[3] || match[4]
    if (spec) specs.push(spec)
  }
  return specs
}

function resolveLocalModule(fromFile, spec) {
  let basePath
  if (spec.startsWith('@/')) {
    basePath = path.join(mainRoot, spec.slice(2))
  } else if (spec.startsWith('.')) {
    basePath = path.resolve(path.dirname(fromFile), spec)
  } else {
    return null
  }
  const candidates = [
    basePath,
    `${basePath}.ts`,
    `${basePath}.mts`,
    path.join(basePath, 'index.ts')
  ]
  for (const candidate of candidates) {
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
      return candidate
    }
  }
  return null
}

function isAllowedElectronShellFile(relPath) {
  if (CORE_DESKTOP_ALLOWLIST.has(relPath)) return false
  if (ALLOWED_ELECTRON_SHELL_PATHS.has(relPath)) return true
  return ALLOWED_ELECTRON_SHELL_PREFIXES.some((prefix) => relPath.startsWith(prefix))
}

const violations = []

// 1. Direct check on every non-shell file under src/main and all files under src/shared
for (const file of [...walkTs(mainRoot), ...walkTs(sharedRoot)]) {
  const rel = path.relative(repoRoot, file).split(path.sep).join('/')
  if (isAllowedElectronShellFile(rel)) continue
  const source = fs.readFileSync(file, 'utf8')
  for (const spec of extractSpecifiers(source)) {
    if (FORBIDDEN_PACKAGES.has(spec) || spec.startsWith('electron/')) {
      violations.push(`Direct Electron import in core file ${rel}: "${spec}"`)
    }
  }
}

// 2. Transitive closure check starting from coreComposition.ts and headless/index.ts (if present)
const roots = [
  path.join(mainRoot, 'app', 'coreComposition.ts'),
  path.join(mainRoot, 'headless', 'index.ts'),
  path.join(mainRoot, 'fileWatcherUtilityHostEntry.ts'),
  path.join(mainRoot, 'schedulerUtilityHostEntry.ts'),
  path.join(mainRoot, 'backgroundExecUtilityHostEntry.ts')
].filter((p) => fs.existsSync(p))

const visited = new Set()
const stack = roots.map((r) => [r, [path.relative(repoRoot, r)]])
while (stack.length > 0) {
  const [current, trail] = stack.pop()
  if (visited.has(current)) continue
  visited.add(current)
  const source = fs.readFileSync(current, 'utf8')
  for (const spec of extractSpecifiers(source)) {
    if (FORBIDDEN_PACKAGES.has(spec) || spec.startsWith('electron/')) {
      violations.push(`Transitive Electron import "${spec}" via ${trail.join(' -> ')}`)
      continue
    }
    const target = resolveLocalModule(current, spec)
    if (target) {
      const relTarget = path.relative(repoRoot, target).split(path.sep).join('/')
      if (isAllowedElectronShellFile(relTarget)) {
        violations.push(`Core imports Electron shell module ${relTarget} via ${trail.join(' -> ')}`)
      } else if (!visited.has(target)) {
        stack.push([target, [...trail, relTarget]])
      }
    }
  }
}

if (violations.length > 0) {
  console.error('Core zero-Electron dependency guard FAILED:')
  for (const v of violations) {
    console.error(`  - ${v}`)
  }
  process.exit(1)
} else {
  console.log(
    `Core zero-Electron dependency guard PASSED (${visited.size} core modules verified across ${roots.length} entrypoints).`
  )
}

#!/usr/bin/env node
/**
 * Static dependency guard verifying that DeepChat NSH, shared contracts, and CLI
 * (`apps/desktop-nsh/src`, `src/shared`, `src/cli`) contain ZERO imports of legacy
 * Electron or Vue packages (`electron`, `electron-store`, `@electron-toolkit/utils`,
 * `electron-updater`, `electron-window-state`, `vue`, `vue-i18n`, `pinia`).
 */
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const scriptDir = path.dirname(fileURLToPath(import.meta.url))
const repoRoot = path.resolve(scriptDir, '..')
const scanRoots = [
  path.join(repoRoot, 'apps', 'desktop-nsh', 'src'),
  path.join(repoRoot, 'src', 'shared'),
  path.join(repoRoot, 'src', 'cli')
]

const FORBIDDEN_PACKAGES = new Set([
  'electron',
  'electron-store',
  '@electron-toolkit/utils',
  'electron-updater',
  'electron-window-state',
  'vue',
  'vue-i18n',
  'vue-router',
  'pinia'
])

function walkTs(dir, out = []) {
  if (!fs.existsSync(dir)) return out
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      walkTs(full, out)
    } else if (
      (entry.name.endsWith('.ts') || entry.name.endsWith('.tsx')) &&
      !entry.name.endsWith('.d.ts')
    ) {
      out.push(full)
    }
  }
  return out
}

function extractSpecifiers(source) {
  const specs = []
  const importRe =
    /(?:^|\n)\s*(?:import|export)\s+[\s\S]*?\bfrom\s+['"]([^'"]+)['"]|(?:^|\n)\s*import\s+['"]([^'"]+)['"]|\bimport\(\s*['"]([^'"]+)['"]\s*\)|\brequire\(\s*['"]([^'"]+)['"]\s*\)/g
  let match
  while ((match = importRe.exec(source)) !== null) {
    const spec = match[1] || match[2] || match[3] || match[4]
    if (spec) specs.push(spec)
  }
  return specs
}

const files = scanRoots.flatMap((root) => walkTs(root))
const violations = []

for (const file of files) {
  const rel = path.relative(repoRoot, file).split(path.sep).join('/')
  const source = fs.readFileSync(file, 'utf8')
  for (const spec of extractSpecifiers(source)) {
    if (FORBIDDEN_PACKAGES.has(spec) || spec.startsWith('electron/')) {
      violations.push(`Forbidden legacy Electron/Vue import in ${rel}: "${spec}"`)
    }
  }
}

if (violations.length > 0) {
  console.error('Zero-Electron/Vue dependency guard FAILED:')
  for (const v of violations) {
    console.error(`  - ${v}`)
  }
  process.exit(1)
} else {
  console.log(
    `Zero-Electron/Vue dependency guard PASSED (${files.length} source files verified across NSH, shared, and CLI).`
  )
}

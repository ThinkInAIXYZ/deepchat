#!/usr/bin/env node

import { builtinModules } from 'node:module'
import { readdir, readFile } from 'node:fs/promises'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { build } from 'vite'

const scriptDirectory = path.dirname(fileURLToPath(import.meta.url))
export const repositoryRoot = path.resolve(scriptDirectory, '..')
export const headlessOutputDirectory = path.join(repositoryRoot, 'out', 'headless')

const FORBIDDEN_EXTERNAL_PACKAGES = new Set([
  'electron',
  'electron-store',
  'electron-updater',
  'electron-window-state',
  '@electron-toolkit/utils',
  '@electron-toolkit/preload'
])

const NODE_BUILTINS = new Set([
  ...builtinModules,
  ...builtinModules.map((mod) => (mod.startsWith('node:') ? mod : `node:${mod}`))
])

function buildExternalMatcher(packageNames) {
  const allowedExternals = new Set(packageNames)
  return (id) => {
    if (id.startsWith('node:') || NODE_BUILTINS.has(id)) {
      return true
    }
    if (FORBIDDEN_EXTERNAL_PACKAGES.has(id) || id.startsWith('electron/')) {
      return false
    }
    if (allowedExternals.has(id)) {
      return true
    }
    for (const pkg of allowedExternals) {
      if (id.startsWith(`${pkg}/`)) {
        return true
      }
    }
    return false
  }
}

async function collectJsFiles(dir, out = []) {
  const entries = await readdir(dir, { withFileTypes: true })
  for (const entry of entries) {
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      await collectJsFiles(full, out)
    } else if (entry.name.endsWith('.js') || entry.name.endsWith('.mjs') || entry.name.endsWith('.cjs')) {
      out.push(full)
    }
  }
  return out
}

async function assertZeroElectronReferences(outDir) {
  const files = await collectJsFiles(outDir)
  const violations = []
  const forbiddenImportRe =
    /\b(?:from\s+|import\s*\(\s*|require\s*\(\s*)['"](electron(?:\/[^'"]*)?|electron-store|electron-updater|electron-window-state|@electron-toolkit\/utils)['"]/g

  for (const file of files) {
    const content = await readFile(file, 'utf8')
    let match
    while ((match = forbiddenImportRe.exec(content)) !== null) {
      violations.push(`${path.relative(repositoryRoot, file)}: forbidden import "${match[1]}"`)
    }
  }

  if (violations.length > 0) {
    throw new Error(
      `Headless Core build output contains forbidden Electron references:\n${violations.map((v) => `  - ${v}`).join('\n')}`
    )
  }

  return files.length
}

function headlessModulePathPlugin() {
  const SUFFIX = '?modulePath'
  const PREFIX = '\0headless-module-path:'
  return {
    name: 'headless-module-path',
    enforce: 'pre',
    async resolveId(source, importer) {
      if (!source.endsWith(SUFFIX)) return null
      const cleanSource = source.slice(0, -SUFFIX.length)
      const resolved = await this.resolve(cleanSource, importer, { skipSelf: true })
      if (!resolved) return null
      return `${PREFIX}${resolved.id}`
    },
    load(id) {
      if (!id.startsWith(PREFIX)) return null
      const targetId = id.slice(PREFIX.length)
      const refId = this.emitFile({
        type: 'chunk',
        id: targetId,
        fileName: `${path.basename(targetId, path.extname(targetId))}.js`
      })
      return `import { fileURLToPath } from 'node:url'\nexport default fileURLToPath(import.meta.ROLLUP_FILE_URL_${refId})\n`
    }
  }
}

export async function buildHeadlessCore(options = {}) {
  const packageJson = JSON.parse(
    await readFile(path.join(repositoryRoot, 'package.json'), 'utf8')
  )
  const outDir = options.outDir ? path.resolve(options.outDir) : headlessOutputDirectory
  const runtimeDeps = Object.keys(packageJson.dependencies ?? {}).filter(
    (name) => !FORBIDDEN_EXTERNAL_PACKAGES.has(name) && name !== 'mermaid'
  )
  // Always keep native/optional packages external so Node resolves platform binaries at runtime.
  runtimeDeps.push('sharp', '@duckdb/node-api')

  await build({
    configFile: false,
    root: repositoryRoot,
    publicDir: false,
    plugins: [headlessModulePathPlugin()],
    resolve: {
      alias: {
        '@': path.join(repositoryRoot, 'src', 'main'),
        '@shared': path.join(repositoryRoot, 'src', 'shared')
      }
    },
    define: {
      __DEEPCHAT_APP_VERSION__: JSON.stringify(packageJson.version)
    },
    build: {
      target: 'node24',
      ssr: true,
      outDir,
      emptyOutDir: true,
      copyPublicDir: false,
      minify: false,
      sourcemap: false,
      rollupOptions: {
        input: {
          index: path.join(repositoryRoot, 'src', 'main', 'headless', 'index.ts'),
          backgroundExecUtilityHost: path.join(
            repositoryRoot,
            'src',
            'main',
            'backgroundExecUtilityHostEntry.ts'
          ),
          fileWatcherUtilityHost: path.join(
            repositoryRoot,
            'src',
            'main',
            'fileWatcherUtilityHostEntry.ts'
          ),
          schedulerUtilityHost: path.join(
            repositoryRoot,
            'src',
            'main',
            'schedulerUtilityHostEntry.ts'
          ),
          lightOcrHelper: path.join(repositoryRoot, 'src', 'main', 'lightOcrHelperEntry.ts')
        },
        external: buildExternalMatcher(runtimeDeps),
        output: {
          format: 'es',
          entryFileNames: '[name].js',
          chunkFileNames: 'chunks/[name]-[hash].js',
          manualChunks: undefined
        }
      }
    },
    logLevel: options.logLevel ?? 'info'
  })

  const scannedFiles = await assertZeroElectronReferences(outDir)
  console.log(
    `Headless Core built cleanly to ${path.relative(repositoryRoot, outDir)} (${scannedFiles} JS files verified Electron-free).`
  )
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  buildHeadlessCore().catch((error) => {
    console.error(error instanceof Error ? error.message : error)
    process.exitCode = 1
  })
}

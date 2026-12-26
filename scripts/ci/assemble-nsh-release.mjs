#!/usr/bin/env node
/**
 * Fail-closed Dual-Manifest Release Assembler for DeepChat NSH.
 *
 * Consumes per-target `nsh-package-meta.json` directories produced by `scripts/package-nsh.mjs`
 * and emits BOTH:
 *   1. Legacy Electron `electron-updater` YAML manifests (`latest-mac.yml`, `latest.yml`,
 *      `latest-linux.yml`, `latest-linux-arm64.yml`, plus `beta-*.yml` for prereleases)
 *      validated through `electron-updater`'s own `parseElectronUpdaterMetadata` parser so
 *      existing Electron v1.2.x users upgrade cleanly in one click.
 *   2. NSH `latest.json` update manifest via `nsh update-manifest` (signed when `--nsh-key` is
 *      supplied) so NSH users receive native incremental/delta updates going forward.
 *   3. `SHA256SUMS.txt` covering all public release assets.
 */
import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import * as fs from 'node:fs'
import * as path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { Scalar, stringify } from 'yaml'

import { parseElectronUpdaterMetadata } from './updater-metadata-consumer.mjs'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const REPO_ROOT = path.resolve(__dirname, '../..')
const NSH_APP_DIR = path.join(REPO_ROOT, 'apps', 'desktop-nsh')
const MINIMUM_DARWIN_VERSION = '23.0.0'

export function parseAssembleArgs(argv) {
  const opts = {
    artifactsDir: null,
    outputDir: null,
    version: null,
    tag: null,
    notesPath: null,
    nshKeyPath: null,
    baseUrl: null,
    allowPartial: false,
    skipNshManifest: false
  }
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]
    const next = argv[i + 1]
    if (arg === '--artifacts-dir' && next) {
      opts.artifactsDir = path.resolve(next)
      i += 1
    } else if (arg === '--output-dir' && next) {
      opts.outputDir = path.resolve(next)
      i += 1
    } else if (arg === '--version' && next) {
      opts.version = next
      i += 1
    } else if (arg === '--tag' && next) {
      opts.tag = next
      i += 1
    } else if (arg === '--notes' && next) {
      opts.notesPath = path.resolve(next)
      i += 1
    } else if (arg === '--nsh-key' && next) {
      opts.nshKeyPath = path.resolve(next)
      i += 1
    } else if (arg === '--base-url' && next) {
      opts.baseUrl = next
      i += 1
    } else if (arg === '--allow-partial') {
      opts.allowPartial = true
    } else if (arg === '--skip-nsh-manifest') {
      opts.skipNshManifest = true
    }
  }
  return opts
}

function sha256And512(filePath) {
  const buf = fs.readFileSync(filePath)
  return {
    bytes: buf.length,
    sha256: createHash('sha256').update(buf).digest('hex'),
    sha512: createHash('sha512').update(buf).digest('base64')
  }
}

function discoverPackageMetas(artifactsDir) {
  const metas = []
  const walk = (dir, depth = 0) => {
    if (depth > 3 || !fs.existsSync(dir)) return
    const metaPath = path.join(dir, 'nsh-package-meta.json')
    if (fs.existsSync(metaPath)) {
      const meta = JSON.parse(fs.readFileSync(metaPath, 'utf8'))
      metas.push({ dir, meta })
      return
    }
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (entry.isDirectory()) {
        walk(path.join(dir, entry.name), depth + 1)
      }
    }
  }
  walk(artifactsDir)
  return metas
}

function writeValidatedUpdaterYaml(outputDir, fileName, metadata) {
  const outPath = path.join(outputDir, fileName)
  const serializable = { ...metadata }
  const quotedDate = new Scalar(metadata.releaseDate)
  quotedDate.type = 'QUOTE_SINGLE'
  serializable.releaseDate = quotedDate
  const yamlText = stringify(serializable)
  fs.writeFileSync(outPath, yamlText, 'utf8')

  // Validate with real `electron-updater` parser so legacy Electron v1.2.x can consume it cleanly!
  const parsed = parseElectronUpdaterMetadata(yamlText, fileName, pathToFileURL(outPath))
  if (parsed.version !== metadata.version) {
    throw new Error(`${fileName}: parsed version mismatch (${parsed.version} !== ${metadata.version})`)
  }
  if (!Array.isArray(parsed.files) || parsed.files.length !== metadata.files.length) {
    throw new Error(`${fileName}: parsed files count mismatch`)
  }
  return outPath
}

function buildMergedElectronMetadata(entries, version, extra = {}) {
  // Deterministic order: x64 first, arm64 second (matches legacy assemble-release.mjs)
  const sorted = [...entries].sort((a, b) => {
    if (a.arch === b.arch) return 0
    return a.arch === 'x64' ? -1 : 1
  })
  const files = sorted.map((item) => ({
    url: item.name,
    sha512: item.sha512,
    size: item.bytes
  }))
  return {
    version,
    files,
    path: files[0].url,
    sha512: files[0].sha512,
    releaseDate: new Date().toISOString(),
    ...extra
  }
}

export function assembleNshRelease(opts) {
  if (!opts.artifactsDir || !opts.outputDir || !opts.version) {
    throw new Error('--artifacts-dir, --output-dir, and --version are required')
  }
  const tag = opts.tag || `v${opts.version}`
  const isPrerelease = opts.version.includes('-')
  const baseUrl =
    opts.baseUrl || `https://github.com/ThinkInAIXYZ/deepchat/releases/download/${tag}`

  fs.mkdirSync(opts.outputDir, { recursive: true })
  const packages = discoverPackageMetas(opts.artifactsDir)
  if (packages.length === 0) {
    throw new Error(`No nsh-package-meta.json found under ${opts.artifactsDir}`)
  }

  const macZips = []
  const winExes = []
  const linuxAppImages = { x64: null, arm64: null }
  const nshArchives = []
  const publicFiles = new Set()

  for (const { dir, meta } of packages) {
    if (meta.version !== opts.version) {
      throw new Error(
        `Package ${meta.target}-${meta.arch} version (${meta.version}) does not match release version (${opts.version})`
      )
    }
    for (const art of meta.artifacts || []) {
      const srcPath = path.join(dir, art.name)
      if (!fs.existsSync(srcPath)) {
        throw new Error(`Missing declared artifact file: ${srcPath}`)
      }
      const verified = sha256And512(srcPath)
      if (verified.bytes !== art.bytes || verified.sha256 !== art.sha256) {
        throw new Error(`Digest mismatch for artifact ${art.name}`)
      }
      const dstPath = path.join(opts.outputDir, art.name)
      fs.copyFileSync(srcPath, dstPath)
      publicFiles.add(art.name)

      if (art.role === 'electron-updater-zip' && meta.target === 'macos') {
        macZips.push({ arch: meta.arch, name: art.name, ...verified })
      } else if (art.role === 'electron-updater-exe' && meta.target === 'windows') {
        winExes.push({ arch: meta.arch, name: art.name, ...verified })
      } else if (art.role === 'electron-updater-appimage' && meta.target === 'linux') {
        linuxAppImages[meta.arch] = { arch: meta.arch, name: art.name, ...verified }
      } else if (art.role === 'nsh-update-archive') {
        nshArchives.push(dstPath)
      }
    }
  }

  if (!opts.allowPartial) {
    const macArches = macZips.map((x) => x.arch).sort().join(',')
    const winArches = winExes.map((x) => x.arch).sort().join(',')
    if (macArches !== 'arm64,x64') {
      throw new Error(`Expected macOS arm64 & x64 updater ZIPs, got: ${macArches || 'none'}`)
    }
    if (winArches !== 'arm64,x64') {
      throw new Error(`Expected Windows arm64 & x64 NSIS EXEs, got: ${winArches || 'none'}`)
    }
    if (!linuxAppImages.x64 || !linuxAppImages.arm64) {
      throw new Error('Expected Linux x64 and arm64 AppImages')
    }
  }

  const emittedManifests = []

  // 1. Legacy Electron `electron-updater` YAML manifests (stable + optional beta channel mirror)
  const channelPrefixes = isPrerelease ? ['latest', 'beta'] : ['latest']

  if (macZips.length > 0) {
    const macMeta = buildMergedElectronMetadata(macZips, opts.version, {
      minimumSystemVersion: MINIMUM_DARWIN_VERSION
    })
    for (const prefix of channelPrefixes) {
      const name = `${prefix}-mac.yml`
      writeValidatedUpdaterYaml(opts.outputDir, name, macMeta)
      publicFiles.add(name)
      emittedManifests.push(name)
    }
  }

  if (winExes.length > 0) {
    const winMeta = buildMergedElectronMetadata(winExes, opts.version)
    for (const prefix of channelPrefixes) {
      const name = `${prefix}.yml`
      writeValidatedUpdaterYaml(opts.outputDir, name, winMeta)
      publicFiles.add(name)
      emittedManifests.push(name)
    }
  }

  if (linuxAppImages.x64) {
    const lx64Meta = buildMergedElectronMetadata([linuxAppImages.x64], opts.version)
    for (const prefix of channelPrefixes) {
      const name = `${prefix}-linux.yml`
      writeValidatedUpdaterYaml(opts.outputDir, name, lx64Meta)
      publicFiles.add(name)
      emittedManifests.push(name)
    }
  }

  if (linuxAppImages.arm64) {
    const larmMeta = buildMergedElectronMetadata([linuxAppImages.arm64], opts.version)
    for (const prefix of channelPrefixes) {
      const name = `${prefix}-linux-arm64.yml`
      writeValidatedUpdaterYaml(opts.outputDir, name, larmMeta)
      publicFiles.add(name)
      emittedManifests.push(name)
    }
  }

  // 2. NSH `latest.json` (+ `latest.json.sig` when signed) via `nsh update-manifest`
  if (!opts.skipNshManifest && nshArchives.length > 0) {
    const nshCfg = JSON.parse(fs.readFileSync(path.join(NSH_APP_DIR, 'nsh.json'), 'utf8'))
    const requiresSignature = Boolean(nshCfg?.updater?.publicKey)
    if (requiresSignature && (!opts.nshKeyPath || !fs.existsSync(opts.nshKeyPath))) {
      throw new Error(
        'apps/desktop-nsh/nsh.json defines updater.publicKey; --nsh-key pointing to the matching signing secret is required to emit latest.json.sig'
      )
    }

    const umArgs = [
      'update-manifest',
      '--entry',
      NSH_APP_DIR,
      '--base-url',
      baseUrl,
      '-o',
      opts.outputDir
    ]
    if (opts.nshKeyPath && fs.existsSync(opts.nshKeyPath)) {
      umArgs.push('--key', opts.nshKeyPath)
    }
    if (opts.notesPath && fs.existsSync(opts.notesPath)) {
      umArgs.push('--notes', opts.notesPath)
    }
    umArgs.push(...nshArchives)
    console.log(`[assemble-nsh-release] > nsh ${umArgs.join(' ')}`)
    const res = spawnSync('nsh', umArgs, { cwd: REPO_ROOT, stdio: 'inherit' })
    if (res.status !== 0) {
      throw new Error(`nsh update-manifest failed with exit code ${res.status}`)
    }
    if (fs.existsSync(path.join(opts.outputDir, 'latest.json'))) {
      publicFiles.add('latest.json')
      emittedManifests.push('latest.json')
    }
    if (fs.existsSync(path.join(opts.outputDir, 'latest.json.sig'))) {
      publicFiles.add('latest.json.sig')
      emittedManifests.push('latest.json.sig')
    } else if (requiresSignature) {
      throw new Error('Expected latest.json.sig to be generated by nsh update-manifest --key')
    }
    for (const entry of fs.readdirSync(opts.outputDir)) {
      if (/^notes\.[A-Za-z0-9-]+\.md$/.test(entry)) {
        publicFiles.add(entry)
        emittedManifests.push(entry)
      }
    }
  }

  // 3. Emit SHA256SUMS.txt
  const sortedNames = [...publicFiles].sort()
  const checksumLines = sortedNames.map((name) => {
    const digest = sha256And512(path.join(opts.outputDir, name)).sha256
    return `${digest}  ${name}`
  })
  fs.writeFileSync(
    path.join(opts.outputDir, 'SHA256SUMS.txt'),
    `${checksumLines.join('\n')}\n`,
    'utf8'
  )

  return {
    version: opts.version,
    tag,
    baseUrl,
    emittedManifests,
    assetCount: sortedNames.length + 1
  }
}

const isMain =
  typeof process.argv[1] === 'string' && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)

if (isMain) {
  try {
    const opts = parseAssembleArgs(process.argv.slice(2))
    const summary = assembleNshRelease(opts)
    console.log('[assemble-nsh-release] Success:', JSON.stringify(summary, null, 2))
  } catch (err) {
    console.error('[assemble-nsh-release] Failed:', err instanceof Error ? err.message : err)
    process.exit(1)
  }
}

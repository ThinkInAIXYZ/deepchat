#!/usr/bin/env node
/**
 * Cross-platform DeepChat NSH packaging, signing, and dual-manifest assembly orchestrator.
 *
 * Wraps `nsh package apps/desktop-nsh` (pure-Rust in-process `deepchat-core` + `deepchat-storage`
 * + `deepchat-infra`, zero resident Node daemon) and assembles:
 *  - Bundled core resources (`model-db`, `acp-registry`, `runtime-versions.json`, `skills`, `cdn`, `cli`)
 *  - Platform-filtered official unpacked plugins (`freefall`/`cua`, `feishu`, `nowledge-mem`, `memcode`)
 *  - macOS `Contents/Helpers/DeepChat Freefall.app`, inside-out signing, notarization, DMG,
 *    legacy Electron `Squirrel.Mac` ZIP + `latest-mac-<arch>.yml`, and NSH `macos-<nshArch>.tar.gz`
 *  - Windows NSIS transition `.exe` (preserving Electron App GUID + `%APPDATA%\DeepChat` + `/S`),
 *    `latest-win-<arch>.yml`, and NSH `windows-<nshArch>.zip`
 *  - Linux AppImage + `.deb` + `latest-linux(-arm64).yml` and NSH `linux-<nshArch>.tar.gz`
 */
import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import * as fs from 'node:fs'
import * as os from 'node:os'
import * as path from 'node:path'
import { fileURLToPath } from 'node:url'
import { Scalar, stringify } from 'yaml'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const REPO_ROOT = path.resolve(__dirname, '..')
const NSH_APP_DIR = path.join(REPO_ROOT, 'apps', 'desktop-nsh')
const MINIMUM_DARWIN_VERSION = '23.0.0'

export function toNshArch(arch) {
  if (arch === 'arm64' || arch === 'aarch64') return 'aarch64'
  return 'x86_64'
}

export function parsePackageArgs(argv) {
  const opts = {
    target:
      process.platform === 'darwin'
        ? 'macos'
        : process.platform === 'win32'
          ? 'windows'
          : 'linux',
    arch: process.arch === 'arm64' ? 'arm64' : 'x64',
    format: null,
    outDir: path.join(REPO_ROOT, 'dist-nsh'),
    signIdentity: null,
    notarize: false,
    requireInstaller: false,
    requireHelpers: true,
    allowMissingHelpers: false,
    skipPrereqs: false,
    skipDmg: false,
    dryRun: false
  }
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]
    const next = argv[i + 1]
    if (arg === '--target' && next) {
      opts.target = next
      i += 1
    } else if (arg === '--arch' && next) {
      opts.arch = next
      i += 1
    } else if (arg === '--format' && next) {
      opts.format = next
      i += 1
    } else if ((arg === '--out' || arg === '-o') && next) {
      opts.outDir = path.resolve(REPO_ROOT, next)
      i += 1
    } else if (arg === '--sign' && next) {
      opts.signIdentity = next
      i += 1
    } else if (arg === '--notarize') {
      opts.notarize = true
    } else if (arg === '--require-installer') {
      opts.requireInstaller = true
    } else if (arg === '--require-helpers') {
      opts.requireHelpers = true
      opts.allowMissingHelpers = false
    } else if (arg === '--allow-missing-helpers') {
      opts.allowMissingHelpers = true
      opts.requireHelpers = false
    } else if (arg === '--skip-prereqs') {
      opts.skipPrereqs = true
    } else if (arg === '--skip-dmg') {
      opts.skipDmg = true
    } else if (arg === '--dry-run') {
      opts.dryRun = true
    }
  }
  return opts
}

export function getRequiredComputerUseHelperSpec(target, arch) {
  if (target === 'macos' && (arch === 'arm64' || arch === 'x64')) {
    return {
      pluginName: 'freefall',
      osKey: 'darwin',
      arch,
      runtimeRelDir: path.join('runtime', 'darwin', arch),
      helperAppRelPath: path.join('runtime', 'darwin', arch, 'DeepChat Freefall.app'),
      helperRelPath: path.join(
        'runtime',
        'darwin',
        arch,
        'DeepChat Freefall.app',
        'Contents',
        'MacOS',
        'deepchat-freefall'
      ),
      catalogRelPath: path.join('runtime', 'darwin', arch, 'tool-catalog.json'),
      buildCommand: `pnpm run plugin:bundle -- --name freefall --platform darwin --arch ${arch}`
    }
  }
  if (target === 'windows' && (arch === 'x64' || arch === 'arm64')) {
    return {
      pluginName: 'cua',
      osKey: 'win32',
      arch,
      runtimeRelDir: path.join('runtime', 'win32', arch),
      helperRelPath: path.join('runtime', 'win32', arch, 'cua-driver.exe'),
      catalogRelPath: path.join('runtime', 'win32', arch, 'tool-catalog.json'),
      buildCommand: `pnpm run plugin:bundle -- --name cua --platform win32 --arch ${arch}`
    }
  }
  if (target === 'linux' && arch === 'x64') {
    return {
      pluginName: 'cua',
      osKey: 'linux',
      arch,
      runtimeRelDir: path.join('runtime', 'linux', arch),
      helperRelPath: path.join('runtime', 'linux', arch, 'cua-driver'),
      catalogRelPath: path.join('runtime', 'linux', arch, 'tool-catalog.json'),
      buildCommand: `pnpm run plugin:bundle -- --name cua --platform linux --arch ${arch}`
    }
  }
  return null
}

function validateToolCatalogFile(catalogPath, issues) {
  if (!fs.existsSync(catalogPath) || !fs.statSync(catalogPath).isFile()) {
    issues.push(`Missing tool catalog: ${catalogPath}`)
    return
  }
  try {
    const parsed = JSON.parse(fs.readFileSync(catalogPath, 'utf8'))
    if (!parsed || !Array.isArray(parsed.tools) || parsed.tools.length === 0) {
      issues.push(`Invalid or empty tool catalog (missing tools array): ${catalogPath}`)
    }
  } catch (error) {
    issues.push(
      `Invalid JSON in tool catalog ${catalogPath}: ${error instanceof Error ? error.message : String(error)}`
    )
  }
}

export function assertComputerUseHelperReady(opts, repoRoot = REPO_ROOT) {
  const spec = getRequiredComputerUseHelperSpec(opts.target, opts.arch)
  if (!spec) {
    return { required: false, spec: null }
  }
  const pluginDir = path.join(repoRoot, 'plugins', spec.pluginName)
  const manifestPath = path.join(pluginDir, 'plugin.json')
  const helperPath = path.join(pluginDir, spec.helperRelPath)
  const catalogPath = path.join(pluginDir, spec.catalogRelPath)
  const issues = []

  if (!fs.existsSync(manifestPath) || !fs.statSync(manifestPath).isFile()) {
    issues.push(`Missing plugin manifest: ${manifestPath}`)
  }
  if (!fs.existsSync(helperPath) || !fs.statSync(helperPath).isFile()) {
    issues.push(`Missing computer-use helper binary: ${helperPath}`)
  }
  validateToolCatalogFile(catalogPath, issues)

  if (issues.length > 0) {
    throw new Error(
      `Required computer-use helper/catalog is missing for ${opts.target}/${opts.arch} (${spec.pluginName}):\n` +
        `${issues.map((issue) => `  - ${issue}`).join('\n')}\n` +
        `Build it before packaging: ${spec.buildCommand}\n` +
        `(For local development without helpers, pass --allow-missing-helpers.)`
    )
  }

  return { required: true, spec, helperPath, catalogPath }
}

export function assertAssembledComputerUseHelper(coreDestDir, opts, appBundlePath = null) {
  const spec = getRequiredComputerUseHelperSpec(opts.target, opts.arch)
  if (!spec) {
    return { required: false, spec: null }
  }
  const assembledPluginDir = path.join(coreDestDir, 'plugins', spec.pluginName)
  const assembledHelperPath = path.join(assembledPluginDir, spec.helperRelPath)
  const assembledCatalogPath = path.join(assembledPluginDir, spec.catalogRelPath)
  const issues = []

  if (!fs.existsSync(assembledHelperPath) || !fs.statSync(assembledHelperPath).isFile()) {
    issues.push(`Assembled package is missing helper binary: ${assembledHelperPath}`)
  }
  validateToolCatalogFile(assembledCatalogPath, issues)

  if (opts.target === 'macos' && appBundlePath) {
    const appHelperBinary = path.join(
      appBundlePath,
      'Contents',
      'Helpers',
      'DeepChat Freefall.app',
      'Contents',
      'MacOS',
      'deepchat-freefall'
    )
    if (!fs.existsSync(appHelperBinary) || !fs.statSync(appHelperBinary).isFile()) {
      issues.push(`Assembled macOS bundle is missing helper app binary: ${appHelperBinary}`)
    }
  }

  if (issues.length > 0) {
    throw new Error(
      `Packaged output is missing required computer-use helper/catalog for ${opts.target}/${opts.arch} (${spec.pluginName}):\n` +
        issues.map((issue) => `  - ${issue}`).join('\n')
    )
  }

  return { required: true, spec, assembledHelperPath, assembledCatalogPath }
}

function runStep(cmd, args, cwd = REPO_ROOT, options = {}) {
  const rendered = [cmd, ...args].join(' ')
  console.log(`[package-nsh] > ${rendered}`)
  const res = spawnSync(cmd, args, {
    cwd,
    stdio: options.capture ? 'pipe' : 'inherit',
    encoding: options.capture ? 'utf8' : undefined,
    env: options.env ?? process.env
  })
  if (res.status !== 0) {
    if (options.capture) {
      if (res.stdout) process.stderr.write(res.stdout)
      if (res.stderr) process.stderr.write(res.stderr)
    }
    throw new Error(`Command failed (${res.status ?? 'signal'}): ${rendered}`)
  }
  return res
}

function commandExists(cmd) {
  const probe = spawnSync(process.platform === 'win32' ? 'where' : 'which', [cmd], {
    stdio: 'ignore'
  })
  return probe.status === 0
}

function copyIfExists(src, dest) {
  if (!fs.existsSync(src)) return false
  fs.mkdirSync(path.dirname(dest), { recursive: true })
  fs.cpSync(src, dest, { recursive: true, force: true, dereference: true })
  return true
}

function hashFile(filePath) {
  const buf = fs.readFileSync(filePath)
  return {
    bytes: buf.length,
    sha256: createHash('sha256').update(buf).digest('hex'),
    sha512: createHash('sha512').update(buf).digest('base64')
  }
}

function isMachOBinary(filePath) {
  try {
    const fd = fs.openSync(filePath, 'r')
    const buf = Buffer.alloc(4)
    const bytesRead = fs.readSync(fd, buf, 0, 4, 0)
    fs.closeSync(fd)
    if (bytesRead < 4) return false
    const magic = buf.readUInt32BE(0)
    return (
      magic === 0xcffaedfe ||
      magic === 0xfeedfacf ||
      magic === 0xcefaedfe ||
      magic === 0xfeedface ||
      magic === 0xcafebabe ||
      magic === 0xbebafeca
    )
  } catch {
    return false
  }
}

export function readAppMetadata() {
  const nshJson = JSON.parse(fs.readFileSync(path.join(NSH_APP_DIR, 'nsh.json'), 'utf8'))
  const rootPkg = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, 'package.json'), 'utf8'))
  return {
    name: nshJson.name || 'DeepChat',
    id: nshJson.id || 'com.wefonk.deepchat',
    version: nshJson.version || rootPkg.version || '1.2.1-beta.1',
    rootPackageVersion: rootPkg.version || null
  }
}

function copyOfficialPlugins(pluginsDestDir, opts) {
  const pluginsSrcRoot = path.join(REPO_ROOT, 'plugins')
  if (!fs.existsSync(pluginsSrcRoot)) return []

  const platformNames =
    opts.target === 'macos'
      ? ['freefall', 'feishu', 'nowledge-mem', 'memcode']
      : opts.target === 'windows'
        ? ['cua', 'feishu', 'nowledge-mem', 'memcode']
        : opts.arch === 'x64'
          ? ['cua', 'feishu', 'nowledge-mem', 'memcode']
          : ['feishu', 'nowledge-mem', 'memcode']

  const targetOsKey =
    opts.target === 'macos' ? 'darwin' : opts.target === 'windows' ? 'win32' : 'linux'
  const assembled = []

  for (const name of platformNames) {
    const src = path.join(pluginsSrcRoot, name)
    if (!fs.existsSync(path.join(src, 'plugin.json'))) continue
    const dest = path.join(pluginsDestDir, name)
    fs.mkdirSync(dest, { recursive: true })
    for (const entry of fs.readdirSync(src, { withFileTypes: true })) {
      if (entry.name === 'node_modules' || entry.name === '.git' || entry.name === 'src') {
        continue
      }
      const entrySrc = path.join(src, entry.name)
      const entryDest = path.join(dest, entry.name)
      if (entry.name === 'runtime' && entry.isDirectory()) {
        // Keep only the target OS + target arch runtime directory!
        const archRuntimeSrc = path.join(entrySrc, targetOsKey, opts.arch)
        if (fs.existsSync(archRuntimeSrc)) {
          copyIfExists(archRuntimeSrc, path.join(entryDest, targetOsKey, opts.arch))
        }
      } else {
        copyIfExists(entrySrc, entryDest)
      }
    }
    assembled.push(name)
  }

  return assembled
}

function assembleCoreAssets(coreDestDir, meta, opts) {
  fs.mkdirSync(coreDestDir, { recursive: true })
  const copied = {
    nativeRustCoreEmbedded: true,
    cli: copyIfExists(path.join(REPO_ROOT, 'out', 'cli'), path.join(coreDestDir, 'cli')),
    modelDb: copyIfExists(
      path.join(REPO_ROOT, 'resources', 'model-db'),
      path.join(coreDestDir, 'resources', 'model-db')
    ),
    acpRegistry: copyIfExists(
      path.join(REPO_ROOT, 'resources', 'acp-registry'),
      path.join(coreDestDir, 'resources', 'acp-registry')
    ),
    runtimeVersions: copyIfExists(
      path.join(REPO_ROOT, 'resources', 'runtime-versions.json'),
      path.join(coreDestDir, 'resources', 'runtime-versions.json')
    ),
    skills: copyIfExists(
      path.join(REPO_ROOT, 'resources', 'skills'),
      path.join(coreDestDir, 'resources', 'skills')
    ),
    cdn: copyIfExists(
      path.join(REPO_ROOT, 'resources', 'cdn'),
      path.join(coreDestDir, 'resources', 'cdn')
    ),
    plugins: copyOfficialPlugins(path.join(coreDestDir, 'plugins'), opts),
    // Optional on-demand runtime binaries (e.g. runtime/node, runtime/uv) for external stdio MCP/tools.
    runtime: copyIfExists(path.join(REPO_ROOT, 'runtime'), path.join(coreDestDir, 'runtime'))
  }

  // Wave 1–5 (M11–M15) guard: retired resident JS daemon, dim host, rtk, and DuckDB must never ship.
  for (const retiredRel of [
    'headless',
    path.join('runtime', 'duckdb'),
    path.join('runtime', 'dim'),
    path.join('runtime', 'rtk')
  ]) {
    const retiredPath = path.join(coreDestDir, retiredRel)
    if (fs.existsSync(retiredPath)) {
      fs.rmSync(retiredPath, { recursive: true, force: true })
    }
  }

  // Remove empty .gitkeep files inside resources
  const gitkeep = path.join(coreDestDir, 'resources', 'model-db', '.gitkeep')
  if (fs.existsSync(gitkeep)) {
    fs.rmSync(gitkeep, { force: true })
  }

  const bundledNodeRel =
    opts.target === 'windows'
      ? path.join('runtime', 'node', 'node.exe')
      : path.join('runtime', 'node', 'bin', 'node')
  const cliBundledNode = fs.existsSync(path.join(coreDestDir, bundledNodeRel))

  const provenance = {
    schemaVersion: 3,
    coreMode: 'native-rust-in-process',
    appName: meta.name,
    bundleId: meta.id,
    version: meta.version,
    target: opts.target,
    arch: opts.arch,
    assembledAt: new Date().toISOString(),
    cliRuntime: {
      bundledNode: cliBundledNode,
      requiresNodeWhenUnbundled: '>=20',
      managedToolchainFallback: true
    },
    assets: copied
  }
  fs.writeFileSync(
    path.join(coreDestDir, 'assembly-manifest.json'),
    `${JSON.stringify(provenance, null, 2)}\n`,
    'utf8'
  )
  if (copied.cli && !cliBundledNode) {
    console.log(
      '[package-nsh] Note: desktop startup uses the in-process Rust core with zero bundled Node; ' +
        'DeepChat CLI resolves bundled runtime/node, PATH, common install locations, or DeepChat ' +
        'Settings -> Toolchains -> Node.js (Node.js >=20 required).'
    )
  }
  return provenance
}

function signMacOsInsideOut(appBundlePath, signIdentity) {
  const entitlements = path.join(REPO_ROOT, 'build', 'entitlements.mac.plist')
  const freefallEntitlements = path.join(REPO_ROOT, 'plugins', 'freefall', 'build', 'entitlements.plist')
  const isAdHoc = signIdentity === '-'
  const commonFlags = isAdHoc
    ? ['--force', '--sign', '-']
    : ['--force', '--options', 'runtime', '--timestamp', '--sign', signIdentity]

  const signHelperBundle = (bundlePath) => {
    const helperFlags = [...commonFlags]
    if (
      path.basename(bundlePath) === 'DeepChat Freefall.app' &&
      fs.existsSync(freefallEntitlements)
    ) {
      helperFlags.push('--entitlements', freefallEntitlements)
    }
    runStep('codesign', [...helperFlags, '--deep', bundlePath])
  }

  // 1. Sign nested Freefall helper if assembled (keep its entitlements)
  const helperApp = path.join(appBundlePath, 'Contents', 'Helpers', 'DeepChat Freefall.app')
  if (fs.existsSync(helperApp)) {
    signHelperBundle(helperApp)
  }

  // 2. Sign any nested .app bundles and Mach-O executables/dylibs/.node addons under Contents/Resources/core
  const coreDir = path.join(appBundlePath, 'Contents', 'Resources', 'core')
  if (fs.existsSync(coreDir)) {
    const nestedAppBundles = []
    const nativeFiles = []
    const walk = (dir) => {
      for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        const full = path.join(dir, entry.name)
        if (entry.isSymbolicLink()) {
          fs.rmSync(full, { force: true })
        } else if (entry.isDirectory()) {
          if (entry.name.endsWith('.app')) {
            nestedAppBundles.push(full)
          } else {
            walk(full)
          }
        } else if (/\.(dylib|node|so)$/i.test(entry.name) || isMachOBinary(full)) {
          nativeFiles.push(full)
        }
      }
    }
    walk(coreDir)
    for (const nestedApp of nestedAppBundles) {
      signHelperBundle(nestedApp)
    }
    for (const file of nativeFiles) {
      runStep('codesign', [...commonFlags, file])
    }
  }

  // 3. Sign main DeepChat.app bundle last (inside-out)
  const mainFlags = [...commonFlags]
  if (!isAdHoc && fs.existsSync(entitlements)) {
    mainFlags.push('--entitlements', entitlements)
  }
  runStep('codesign', [...mainFlags, appBundlePath])
  runStep('codesign', ['--verify', '--deep', '--strict', appBundlePath])
}

function submitNotarization(targetPath) {
  const appleId = process.env.DEEPCHAT_APPLE_NOTARY_USERNAME
  const teamId = process.env.DEEPCHAT_APPLE_NOTARY_TEAM_ID
  const password = process.env.DEEPCHAT_APPLE_NOTARY_PASSWORD
  if (appleId && teamId && password) {
    runStep('xcrun', [
      'notarytool',
      'submit',
      targetPath,
      '--apple-id',
      appleId,
      '--team-id',
      teamId,
      '--password',
      password,
      '--wait'
    ])
  } else {
    runStep('xcrun', [
      'notarytool',
      'submit',
      targetPath,
      '--keychain-profile',
      process.env.APPLE_NOTARY_PROFILE || 'DeepChatNotary',
      '--wait'
    ])
  }
}

function createMacDmg(appBundlePath, dmgPath, meta, signIdentity, notarize) {
  const stagingDir = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-nsh-dmg-'))
  try {
    const stagedApp = path.join(stagingDir, `${meta.name}.app`)
    runStep('ditto', [appBundlePath, stagedApp])
    fs.symlinkSync('/Applications', path.join(stagingDir, 'Applications'))
    if (fs.existsSync(dmgPath)) {
      fs.rmSync(dmgPath, { force: true })
    }
    runStep('hdiutil', [
      'create',
      '-volname',
      `${meta.name} ${meta.version}`,
      '-srcfolder',
      stagingDir,
      '-ov',
      '-format',
      'UDZO',
      dmgPath
    ])
    if (signIdentity && signIdentity !== '-') {
      runStep('codesign', ['--force', '--timestamp', '--sign', signIdentity, dmgPath])
      if (notarize) {
        submitNotarization(dmgPath)
        runStep('xcrun', ['stapler', 'staple', dmgPath])
      }
    }
  } finally {
    fs.rmSync(stagingDir, { recursive: true, force: true })
  }
}

function writeElectronUpdaterYaml(filePath, { version, fileName, sha512, bytes, minimumSystemVersion }) {
  const releaseDate = new Scalar(new Date().toISOString())
  releaseDate.type = 'QUOTE_SINGLE'
  const doc = {
    version,
    files: [
      {
        url: fileName,
        sha512,
        size: bytes
      }
    ],
    path: fileName,
    sha512,
    releaseDate,
    ...(minimumSystemVersion ? { minimumSystemVersion } : {})
  }
  fs.writeFileSync(filePath, stringify(doc), 'utf8')
}

export function buildPackagePlan(opts) {
  const meta = readAppMetadata()
  const nshArch = toNshArch(opts.arch)
  const nshMacArch = opts.arch === 'x64' ? 'x86_64' : 'arm64'
  return {
    meta,
    target: opts.target,
    arch: opts.arch,
    nshArch,
    requireHelpers: !opts.allowMissingHelpers,
    requiredComputerUseHelper: getRequiredComputerUseHelperSpec(opts.target, opts.arch),
    cliRuntimeRequirement: {
      desktopRequiresBundledNode: false,
      cliRequiresNode: '>=20',
      resolutionOrder: [
        'bundled runtime/node',
        'PATH',
        'DeepChat managed Node toolchain',
        'common system/version-manager install paths'
      ]
    },
    nshPackageArgs: [
      'package',
      NSH_APP_DIR,
      '--target',
      opts.target,
      '-o',
      opts.outDir,
      ...(opts.target === 'macos' ? ['--arch', nshMacArch] : []),
      ...(opts.format ? ['--format', opts.format] : [])
    ],
    coreRelativeDest:
      opts.target === 'macos'
        ? path.join(`${meta.name}.app`, 'Contents', 'Resources', 'core')
        : path.join(meta.name, 'core')
  }
}

async function main() {
  const opts = parsePackageArgs(process.argv.slice(2))
  const plan = buildPackagePlan(opts)

  if (opts.dryRun) {
    console.log(JSON.stringify(plan, null, 2))
    return
  }

  if (!opts.allowMissingHelpers) {
    assertComputerUseHelperReady(opts, REPO_ROOT)
  }

  fs.mkdirSync(opts.outDir, { recursive: true })

  if (!opts.skipPrereqs) {
    runStep('pnpm', ['run', 'nsh:locales:check'])
    runStep('pnpm', ['run', 'nsh:icons:check'])
    runStep('pnpm', ['run', 'check:core-no-electron'])
    if (!fs.existsSync(path.join(REPO_ROOT, 'resources', 'model-db', 'providers.json'))) {
      runStep('node', ['scripts/fetch-provider-db.mjs'])
    }
    if (!fs.existsSync(path.join(REPO_ROOT, 'resources', 'acp-registry', 'registry.json'))) {
      runStep('node', ['scripts/fetch-acp-registry.mjs'])
    }
    if (fs.existsSync(path.join(REPO_ROOT, 'scripts', 'build-cli.mjs'))) {
      runStep('pnpm', ['run', 'cli:build'])
    }
  }

  // Always run `nsh package` WITHOUT `--sign` on macOS so we inject `core/` & helpers before inside-out signing.
  const nshEnv =
    opts.target === 'linux'
      ? {
          ...process.env,
          APPIMAGE_EXTRACT_AND_RUN: '1',
          ARCH: plan.nshArch
        }
      : process.env
  runStep('nsh', plan.nshPackageArgs, REPO_ROOT, { env: nshEnv })

  const coreDest = path.join(opts.outDir, plan.coreRelativeDest)
  const provenance = assembleCoreAssets(coreDest, plan.meta, opts)
  console.log('[package-nsh] Assembled core assets:', JSON.stringify(provenance.assets))

  const artifacts = []

  if (opts.target === 'macos') {
    const appBundle = path.join(opts.outDir, `${plan.meta.name}.app`)
    const freefallCandidates = [
      path.join(REPO_ROOT, 'build', 'managed-helpers', 'DeepChat Freefall.app'),
      path.join(
        REPO_ROOT,
        'plugins',
        'freefall',
        'runtime',
        'darwin',
        opts.arch,
        'DeepChat Freefall.app'
      )
    ]
    const freefallHelperSrc = freefallCandidates.find((p) => fs.existsSync(p))
    if (freefallHelperSrc) {
      // Preserve macOS app bundle structure & code signature layout cleanly with ditto
      const destHelper = path.join(appBundle, 'Contents', 'Helpers', 'DeepChat Freefall.app')
      fs.mkdirSync(path.dirname(destHelper), { recursive: true })
      runStep('ditto', [freefallHelperSrc, destHelper])
    }

    if (!opts.allowMissingHelpers) {
      assertAssembledComputerUseHelper(coreDest, opts, appBundle)
    }

    if (opts.signIdentity) {
      signMacOsInsideOut(appBundle, opts.signIdentity)
    }

    // 1. Legacy Electron Squirrel.Mac updater ZIP (ditto preserves signatures, resource forks & symlinks!)
    const squirrelZipName = `${plan.meta.name}-${plan.meta.version}-mac-${opts.arch}.zip`
    const squirrelZipPath = path.join(opts.outDir, squirrelZipName)
    if (fs.existsSync(squirrelZipPath)) fs.rmSync(squirrelZipPath, { force: true })
    runStep('ditto', ['-c', '-k', '--sequesterRsrc', '--keepParent', appBundle, squirrelZipPath])

    if (opts.notarize && opts.signIdentity && opts.signIdentity !== '-') {
      submitNotarization(squirrelZipPath)
      runStep('xcrun', ['stapler', 'staple', appBundle])
      runStep('spctl', ['--assess', '--type', 'execute', '-v', appBundle])
      // Rebuild Squirrel.Mac ZIP after stapling so notarization ticket is inside the shipped .app!
      fs.rmSync(squirrelZipPath, { force: true })
      runStep('ditto', ['-c', '-k', '--sequesterRsrc', '--keepParent', appBundle, squirrelZipPath])
    }

    const squirrelHashes = hashFile(squirrelZipPath)
    artifacts.push({ role: 'electron-updater-zip', name: squirrelZipName, ...squirrelHashes })

    const macYmlName = `latest-mac-${opts.arch}.yml`
    writeElectronUpdaterYaml(path.join(opts.outDir, macYmlName), {
      version: plan.meta.version,
      fileName: squirrelZipName,
      sha512: squirrelHashes.sha512,
      bytes: squirrelHashes.bytes,
      minimumSystemVersion: MINIMUM_DARWIN_VERSION
    })

    // 2. NSH update archive (exact `macos-<aarch64|x86_64>.tar.gz` name for `nsh update-manifest`)
    const nshArchiveName = `${plan.meta.name}-${plan.meta.version}-macos-${plan.nshArch}.tar.gz`
    const nshArchivePath = path.join(opts.outDir, nshArchiveName)
    if (fs.existsSync(nshArchivePath)) fs.rmSync(nshArchivePath, { force: true })
    runStep('tar', ['-czf', nshArchivePath, '-C', opts.outDir, `${plan.meta.name}.app`])
    artifacts.push({ role: 'nsh-update-archive', name: nshArchiveName, ...hashFile(nshArchivePath) })

    // 3. User-facing macOS DMG installer
    if (!opts.skipDmg && commandExists('hdiutil')) {
      const dmgName = `${plan.meta.name}-${plan.meta.version}-mac-${opts.arch}.dmg`
      const dmgPath = path.join(opts.outDir, dmgName)
      createMacDmg(appBundle, dmgPath, plan.meta, opts.signIdentity, opts.notarize)
      artifacts.push({ role: 'installer-dmg', name: dmgName, ...hashFile(dmgPath) })
    }

    console.log(`[package-nsh] macOS artifacts ready in ${opts.outDir}`)
  } else if (opts.target === 'windows') {
    if (!opts.allowMissingHelpers) {
      assertAssembledComputerUseHelper(coreDest, opts)
    }
    const appDir = path.join(opts.outDir, plan.meta.name)
    // 1. Repack NSH Windows update archive WITH `core/` assets included!
    const nshZipName = `${plan.meta.name}-${plan.meta.version}-windows-${plan.nshArch}.zip`
    const nshZipPath = path.join(opts.outDir, nshZipName)
    if (fs.existsSync(nshZipPath)) fs.rmSync(nshZipPath, { force: true })
    if (process.platform === 'win32') {
      runStep('powershell', [
        '-NoProfile',
        '-Command',
        `Compress-Archive -Path "${appDir}\\*" -DestinationPath "${nshZipPath}" -Force`
      ])
    } else if (commandExists('zip')) {
      runStep('zip', ['-rq', nshZipPath, '.'], appDir)
    }
    if (fs.existsSync(nshZipPath)) {
      artifacts.push({ role: 'nsh-update-archive', name: nshZipName, ...hashFile(nshZipPath) })
    }

    // 2. Build NSIS transition installer `.exe` compatible with legacy Electron `electron-updater` (`/S`)
    const nsiScript = path.join(REPO_ROOT, 'build', 'nsis-nsh-installer.nsi')
    const exeName = `${plan.meta.name}-${plan.meta.version}-windows-${opts.arch}.exe`
    const exePath = path.join(opts.outDir, exeName)
    if (commandExists('makensis')) {
      runStep('makensis', [
        `-DPRODUCT_NAME=${plan.meta.name}`,
        `-DAPP_ID=${plan.meta.id}`,
        `-DAPP_VERSION=${plan.meta.version}`,
        `-DTARGET_ARCH=${opts.arch}`,
        `-DSOURCE_DIR=${appDir}`,
        `-DOUT_FILE=${exePath}`,
        nsiScript
      ])
      const exeHashes = hashFile(exePath)
      artifacts.push({ role: 'electron-updater-exe', name: exeName, ...exeHashes })
      writeElectronUpdaterYaml(path.join(opts.outDir, `latest-win-${opts.arch}.yml`), {
        version: plan.meta.version,
        fileName: exeName,
        sha512: exeHashes.sha512,
        bytes: exeHashes.bytes
      })
    } else if (opts.requireInstaller) {
      throw new Error('makensis is required to build Windows NSIS transition installer')
    } else {
      console.warn('[package-nsh] makensis not found; skipped Windows NSIS .exe generation.')
    }
  } else if (opts.target === 'linux') {
    if (!opts.allowMissingHelpers) {
      assertAssembledComputerUseHelper(coreDest, opts)
    }
    const appDir = path.join(opts.outDir, plan.meta.name)
    // 1. Repack NSH Linux update archive WITH `core/` assets included!
    const nshTarName = `${plan.meta.name}-${plan.meta.version}-linux-${plan.nshArch}.tar.gz`
    const nshTarPath = path.join(opts.outDir, nshTarName)
    if (fs.existsSync(nshTarPath)) fs.rmSync(nshTarPath, { force: true })
    runStep('tar', ['-czf', nshTarPath, '-C', opts.outDir, plan.meta.name])
    artifacts.push({ role: 'nsh-update-archive', name: nshTarName, ...hashFile(nshTarPath) })

    // 2. Rebuild Linux AppImage WITH assembled `core/` injected (so first-time & Electron->NSH upgrades have model-db/skills/plugins!)
    const outFiles = fs.readdirSync(opts.outDir)
    const rawAppImageFile = outFiles.find((f) => f.endsWith('.AppImage'))
    const existingAppDirName = outFiles.find((f) => f.endsWith('.AppDir'))
    if (rawAppImageFile || existingAppDirName || opts.format === 'appimage') {
      const targetAppImageName = `${plan.meta.name}-${plan.meta.version}-linux-${opts.arch}.AppImage`
      const targetAppImagePath = path.join(opts.outDir, targetAppImageName)
      const appImageToolBin = process.env.NSH_APPIMAGETOOL || (commandExists('appimagetool') ? 'appimagetool' : null)
      if (!appImageToolBin) {
        throw new Error(
          'appimagetool is required to inject core/ assets into the Linux AppImage (set NSH_APPIMAGETOOL or put appimagetool on PATH).'
        )
      }

      const stagingRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-nsh-appimage-'))
      try {
        let appDirWorkPath = null
        if (existingAppDirName) {
          appDirWorkPath = path.join(stagingRoot, existingAppDirName)
          fs.cpSync(path.join(opts.outDir, existingAppDirName), appDirWorkPath, {
            recursive: true,
            verbatimSymlinks: true
          })
        } else if (rawAppImageFile) {
          const rawAppImagePath = path.join(opts.outDir, rawAppImageFile)
          fs.chmodSync(rawAppImagePath, 0o755)
          runStep(rawAppImagePath, ['--appimage-extract'], stagingRoot, {
            env: { ...process.env, APPIMAGE_EXTRACT_AND_RUN: '1' }
          })
          appDirWorkPath = path.join(stagingRoot, 'squashfs-root')
        }

        if (!appDirWorkPath || !fs.existsSync(appDirWorkPath)) {
          throw new Error('Failed to locate or extract Linux AppDir for core/ asset injection.')
        }

        const appDirBin = path.join(appDirWorkPath, 'usr', 'bin')
        const injectedCoreDest = fs.existsSync(appDirBin)
          ? path.join(appDirBin, 'core')
          : path.join(appDirWorkPath, 'core')
        fs.rmSync(injectedCoreDest, { recursive: true, force: true })
        fs.cpSync(coreDest, injectedCoreDest, { recursive: true, dereference: true })

        if (rawAppImageFile) {
          fs.rmSync(path.join(opts.outDir, rawAppImageFile), { force: true })
        }
        if (fs.existsSync(targetAppImagePath)) {
          fs.rmSync(targetAppImagePath, { force: true })
        }
        runStep(appImageToolBin, ['--no-appstream', appDirWorkPath, targetAppImagePath], REPO_ROOT, {
          env: {
            ...process.env,
            APPIMAGE_EXTRACT_AND_RUN: '1',
            ARCH: plan.nshArch
          }
        })
        fs.chmodSync(targetAppImagePath, 0o755)
      } finally {
        fs.rmSync(stagingRoot, { recursive: true, force: true })
      }

      const aiHashes = hashFile(targetAppImagePath)
      artifacts.push({ role: 'electron-updater-appimage', name: targetAppImageName, ...aiHashes })
      const ymlName = opts.arch === 'arm64' ? 'latest-linux-arm64.yml' : 'latest-linux.yml'
      writeElectronUpdaterYaml(path.join(opts.outDir, ymlName), {
        version: plan.meta.version,
        fileName: targetAppImageName,
        sha512: aiHashes.sha512,
        bytes: aiHashes.bytes
      })
    }
    const debFile = outFiles.find((f) => f.endsWith('.deb'))
    if (debFile) {
      artifacts.push({
        role: 'installer-deb',
        name: debFile,
        ...hashFile(path.join(opts.outDir, debFile))
      })
    }
  }

  const packageMeta = {
    schemaVersion: 1,
    target: opts.target,
    arch: opts.arch,
    nshArch: plan.nshArch,
    version: plan.meta.version,
    bundleId: plan.meta.id,
    createdAt: new Date().toISOString(),
    artifacts
  }
  fs.writeFileSync(
    path.join(opts.outDir, 'nsh-package-meta.json'),
    `${JSON.stringify(packageMeta, null, 2)}\n`,
    'utf8'
  )
}

const isMain =
  typeof process.argv[1] === 'string' && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)

if (isMain) {
  main().catch((err) => {
    console.error('[package-nsh] Failed:', err instanceof Error ? err.message : err)
    process.exit(1)
  })
}

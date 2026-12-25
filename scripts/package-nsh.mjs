#!/usr/bin/env node
/**
 * Cross-platform DeepChat NSH post-packaging assembly & signing orchestrator (M10).
 *
 * Wraps `nsh package apps/desktop-nsh` and post-assembles DeepChat's Headless Core daemon
 * (`out/headless/`), CLI (`out/cli/`), bundled runtime assets, and platform helper bundles
 * (e.g. macOS `DeepChat Freefall.app` in `Contents/Helpers/`), followed by inside-out signing,
 * optional notarization, and update archive emission for `nsh update-manifest`.
 */
import { spawnSync } from 'node:child_process'
import * as fs from 'node:fs'
import * as path from 'node:path'
import { fileURLToPath } from 'node:url'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const REPO_ROOT = path.resolve(__dirname, '..')
const NSH_APP_DIR = path.join(REPO_ROOT, 'apps', 'desktop-nsh')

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
    skipPrereqs: false,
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
    } else if (arg === '--skip-prereqs') {
      opts.skipPrereqs = true
    } else if (arg === '--dry-run') {
      opts.dryRun = true
    }
  }
  return opts
}

function runStep(cmd, args, cwd = REPO_ROOT) {
  const rendered = [cmd, ...args].join(' ')
  console.log(`[package-nsh] > ${rendered}`)
  const res = spawnSync(cmd, args, { cwd, stdio: 'inherit', env: process.env })
  if (res.status !== 0) {
    throw new Error(`Command failed (${res.status ?? 'signal'}): ${rendered}`)
  }
}

function copyIfExists(src, dest) {
  if (!fs.existsSync(src)) return false
  fs.mkdirSync(path.dirname(dest), { recursive: true })
  fs.cpSync(src, dest, { recursive: true, force: true, dereference: true })
  return true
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

function readAppMetadata() {
  const nshJson = JSON.parse(fs.readFileSync(path.join(NSH_APP_DIR, 'nsh.json'), 'utf8'))
  return {
    name: nshJson.name || 'DeepChat',
    id: nshJson.id || 'com.wefonk.deepchat',
    version: nshJson.version || '1.2.1-beta.1'
  }
}

function assembleCoreAssets(coreDestDir, meta, opts) {
  fs.mkdirSync(coreDestDir, { recursive: true })
  const copied = {
    headless: copyIfExists(path.join(REPO_ROOT, 'out', 'headless'), path.join(coreDestDir, 'headless')),
    cli: copyIfExists(path.join(REPO_ROOT, 'out', 'cli'), path.join(coreDestDir, 'cli')),
    bundledPlugins: copyIfExists(
      path.join(REPO_ROOT, 'build', 'bundled-plugins'),
      path.join(coreDestDir, 'plugins')
    ),
    runtime: copyIfExists(path.join(REPO_ROOT, 'runtime'), path.join(coreDestDir, 'runtime')),
    skills: copyIfExists(
      path.join(REPO_ROOT, 'resources', 'skills'),
      path.join(coreDestDir, 'resources', 'skills')
    ),
    cdn: copyIfExists(
      path.join(REPO_ROOT, 'resources', 'cdn'),
      path.join(coreDestDir, 'resources', 'cdn')
    )
  }

  if (!copied.headless) {
    throw new Error('Missing out/headless bundle. Run `pnpm run build:headless` before packaging.')
  }

  // Wave 1 (M11) & Wave 2 (M12) guard: retired helpers & DuckDB assets must never reappear.
  for (const retired of ['fileWatcherUtilityHost.js', 'lightOcrHelper.js']) {
    const retiredPath = path.join(coreDestDir, 'headless', retired)
    if (fs.existsSync(retiredPath)) {
      throw new Error(`Retired M11 helper unexpectedly present in bundle: ${retiredPath}`)
    }
  }
  const retiredDuckdbDir = path.join(coreDestDir, 'runtime', 'duckdb')
  if (fs.existsSync(retiredDuckdbDir)) {
    fs.rmSync(retiredDuckdbDir, { recursive: true, force: true })
  }

  const provenance = {
    schemaVersion: 1,
    appName: meta.name,
    bundleId: meta.id,
    version: meta.version,
    target: opts.target,
    arch: opts.arch,
    assembledAt: new Date().toISOString(),
    assets: copied
  }
  fs.writeFileSync(
    path.join(coreDestDir, 'assembly-manifest.json'),
    `${JSON.stringify(provenance, null, 2)}\n`,
    'utf8'
  )
  return provenance
}

function signMacOsInsideOut(appBundlePath, signIdentity) {
  const entitlements = path.join(REPO_ROOT, 'build', 'entitlements.mac.plist')
  const isAdHoc = signIdentity === '-'
  const commonFlags = isAdHoc
    ? ['--force', '--sign', '-']
    : ['--force', '--options', 'runtime', '--timestamp', '--sign', signIdentity]

  // 1. Sign nested Freefall helper if assembled
  const helperApp = path.join(appBundlePath, 'Contents', 'Helpers', 'DeepChat Freefall.app')
  if (fs.existsSync(helperApp)) {
    runStep('codesign', [...commonFlags, '--deep', helperApp])
  }

  // 2. Sign any Mach-O executables/dylibs/.node addons under Contents/Resources/core
  const coreDir = path.join(appBundlePath, 'Contents', 'Resources', 'core')
  if (fs.existsSync(coreDir)) {
    const nativeFiles = []
    const walk = (dir) => {
      for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        const full = path.join(dir, entry.name)
        if (entry.isSymbolicLink()) {
          // Never leave stray symlinks inside a signed macOS bundle
          fs.rmSync(full, { force: true })
        } else if (entry.isDirectory()) {
          walk(full)
        } else if (entry.name.endsWith('.duckdb_extension')) {
          // DuckDB extensions carry a trailing metadata footer that Apple codesign rejects.
          continue
        } else if (/\.(dylib|node|so)$/i.test(entry.name) || isMachOBinary(full)) {
          nativeFiles.push(full)
        }
      }
    }
    walk(coreDir)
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

function generateWindowsInnoExtension(outDir, meta, arch) {
  const issPath = path.join(outDir, `DeepChat-${meta.version}-windows-${arch}.iss`)
  const script = [
    `; DeepChat NSH Windows Inno Setup Extension (preserves %APPDATA%\\DeepChat userData)`,
    `[Setup]`,
    `AppName=${meta.name}`,
    `AppVersion=${meta.version}`,
    `AppId={{${meta.id}}}`,
    `DefaultDirName={autopf}\\${meta.name}`,
    `DisableProgramGroupPage=yes`,
    `OutputBaseFilename=DeepChat-${meta.version}-windows-${arch}-setup`,
    `Compression=lzma2/ultra64`,
    `SolidCompression=yes`,
    ``,
    `[Files]`,
    `Source: "${meta.name}\\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs`,
    ``,
    `[UninstallRun]`,
    `Filename: "{app}\\${meta.name}.exe"; Parameters: "--nsh-unregister"; Flags: runhidden; RunOnceId: "UnregisterNsh"`
  ].join('\n')
  fs.writeFileSync(issPath, `${script}\n`, 'utf8')
  return issPath
}

function generateLinuxFlatpakExtension(outDir, meta) {
  const manifestPath = path.join(outDir, `${meta.id}.flatpak.json`)
  const manifest = {
    'app-id': meta.id,
    runtime: 'org.gnome.Platform',
    'runtime-version': '47',
    sdk: 'org.gnome.Sdk',
    command: 'deepchat',
    'finish-args': [
      '--share=ipc',
      '--socket=fallback-x11',
      '--socket=wayland',
      '--device=dri',
      '--share=network',
      '--talk-name=org.freedesktop.secrets',
      '--filesystem=xdg-config/DeepChat:create'
    ],
    modules: [
      {
        name: 'deepchat-nsh',
        buildsystem: 'simple',
        'build-commands': [
          'install -Dm755 DeepChat /app/bin/deepchat',
          'cp -r core /app/share/deepchat/core'
        ]
      }
    ]
  }
  fs.writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`, 'utf8')
  return manifestPath
}

export function buildPackagePlan(opts) {
  const meta = readAppMetadata()
  const nshArch = opts.arch === 'x64' ? 'x86_64' : opts.arch
  return {
    meta,
    target: opts.target,
    arch: opts.arch,
    nshPackageArgs: [
      'package',
      NSH_APP_DIR,
      '--target',
      opts.target,
      '-o',
      opts.outDir,
      ...(opts.target === 'macos' ? ['--arch', nshArch] : []),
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

  fs.mkdirSync(opts.outDir, { recursive: true })

  if (!opts.skipPrereqs) {
    runStep('pnpm', ['run', 'nsh:locales:check'])
    runStep('pnpm', ['run', 'nsh:icons:check'])
    runStep('pnpm', ['run', 'check:core-no-electron'])
    runStep('pnpm', ['run', 'build:headless'])
    if (fs.existsSync(path.join(REPO_ROOT, 'scripts', 'build-cli.mjs'))) {
      runStep('pnpm', ['run', 'cli:build'])
    }
  }

  // Always run `nsh package` WITHOUT `--sign` on macOS so we can inject `core/` & helpers before inside-out signing.
  runStep('nsh', plan.nshPackageArgs)

  const coreDest = path.join(opts.outDir, plan.coreRelativeDest)
  const provenance = assembleCoreAssets(coreDest, plan.meta, opts)
  console.log('[package-nsh] Assembled core assets:', JSON.stringify(provenance.assets))

  if (opts.target === 'macos') {
    const appBundle = path.join(opts.outDir, `${plan.meta.name}.app`)
    const freefallHelperSrc = path.join(
      REPO_ROOT,
      'build',
      'managed-helpers',
      'DeepChat Freefall.app'
    )
    if (fs.existsSync(freefallHelperSrc)) {
      copyIfExists(
        freefallHelperSrc,
        path.join(appBundle, 'Contents', 'Helpers', 'DeepChat Freefall.app')
      )
    }

    if (opts.signIdentity) {
      signMacOsInsideOut(appBundle, opts.signIdentity)
    }

    if (opts.notarize && opts.signIdentity && opts.signIdentity !== '-') {
      const zipPath = path.join(opts.outDir, `${plan.meta.name}-${plan.meta.version}-notarize.zip`)
      runStep('ditto', ['-c', '-k', '--keepParent', appBundle, zipPath])
      runStep('xcrun', [
        'notarytool',
        'submit',
        zipPath,
        '--keychain-profile',
        process.env.APPLE_NOTARY_PROFILE || 'DeepChatNotary',
        '--wait'
      ])
      runStep('xcrun', ['stapler', 'staple', appBundle])
      runStep('spctl', ['--assess', '--type', 'execute', '-v', appBundle])
    }

    // Emit update archive compatible with `nsh update-manifest`
    const archivePath = path.join(
      opts.outDir,
      `${plan.meta.name}-${plan.meta.version}-macos-${opts.arch}.tar.gz`
    )
    runStep('tar', ['-czf', archivePath, '-C', opts.outDir, `${plan.meta.name}.app`])
    console.log(`[package-nsh] Ready: ${appBundle} and ${archivePath}`)
  } else if (opts.target === 'windows') {
    const issPath = generateWindowsInnoExtension(opts.outDir, plan.meta, opts.arch)
    console.log(`[package-nsh] Generated Inno Setup script: ${issPath}`)
  } else if (opts.target === 'linux') {
    const flatpakPath = generateLinuxFlatpakExtension(opts.outDir, plan.meta)
    console.log(`[package-nsh] Generated Flatpak manifest: ${flatpakPath}`)
  }
}

const isMain =
  typeof process.argv[1] === 'string' && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)

if (isMain) {
  main().catch((err) => {
    console.error('[package-nsh] Failed:', err instanceof Error ? err.message : err)
    process.exit(1)
  })
}

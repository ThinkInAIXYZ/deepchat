import { execFileSync, spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import fs from 'node:fs/promises'
import fsSync from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { unzipSync } from 'fflate'
import {
  CUA_DARWIN_HELPER_APP_NAME,
  CUA_DARWIN_HELPER_BUNDLE_IDENTIFIER,
  CUA_DARWIN_HELPER_EXECUTABLE_NAME,
  findDisallowedDarwinLoadPaths,
  parseDarwinLinkedLibraries,
  parseDarwinRpaths
} from './cua-macos-contract.mjs'
import { signMacHelper } from './sign-cua-helper.mjs'
import { parseCuaToolCatalog } from './cua-tool-catalog-contract.mjs'
import {
  verifyCuaRuntimeIntegrity,
  writeCuaRuntimeIntegrityDescriptor
} from './package-plugin.mjs'
import {
  assertCuaEntitlements,
  assertCuaMachOLoadPaths,
  inspectCuaHelperBundle
} from './ci/verify-cua-macos-helper.mjs'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const rootDir = process.env.DEEPCHAT_ROOT_DIR
  ? path.resolve(process.env.DEEPCHAT_ROOT_DIR)
  : path.resolve(__dirname, '..')
const pluginDir = process.env.DEEPCHAT_CUA_PLUGIN_DIR
  ? path.resolve(process.env.DEEPCHAT_CUA_PLUGIN_DIR)
  : path.join(rootDir, 'plugins', 'cua')
const vendorRoot = process.env.DEEPCHAT_CUA_VENDOR_ROOT
  ? path.resolve(process.env.DEEPCHAT_CUA_VENDOR_ROOT)
  : path.join(pluginDir, 'vendor', 'cua-driver')
const upstreamMetadataPath = path.join(vendorRoot, 'upstream.json')
const helperBinaryName = 'cua-driver'
export const darwinHelperAppDirName = CUA_DARWIN_HELPER_APP_NAME
export const darwinHelperBinaryName = CUA_DARWIN_HELPER_EXECUTABLE_NAME
export const darwinHelperBundleIdentifier = CUA_DARWIN_HELPER_BUNDLE_IDENTIFIER
const darwinHelperBundleName = 'DeepChat Computer Use'

const targetAssetKeys = {
  'win32/x64': 'windows-x64',
  'win32/arm64': 'windows-arm64',
  'linux/x64': 'linux-x64'
}

const executableByTarget = {
  darwin: path.join(darwinHelperAppDirName, 'Contents', 'MacOS', darwinHelperBinaryName),
  win32: `${helperBinaryName}.exe`,
  linux: helperBinaryName
}

function parseArgs(argv) {
  const args = new Map()
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index]
    if (!arg.startsWith('--')) {
      continue
    }
    const key = arg.slice(2)
    const next = argv[index + 1]
    if (next && !next.startsWith('--')) {
      args.set(key, next)
      index += 1
    } else {
      args.set(key, 'true')
    }
  }
  return args
}

function run(command, args, options = {}) {
  console.log(`$ ${command} ${args.join(' ')}`)
  execFileSync(command, args, {
    cwd: rootDir,
    stdio: 'inherit',
    ...options
  })
}

function read(command, args, options = {}) {
  return execFileSync(command, args, {
    cwd: rootDir,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
    ...options
  }).trim()
}

function ensureTool(command, args = ['--version']) {
  const result = spawnSync(command, args, { stdio: 'ignore' })
  if (result.error) {
    throw new Error(`Required tool is missing: ${command}`)
  }
}

async function pathExists(targetPath) {
  try {
    await fs.access(targetPath)
    return true
  } catch {
    return false
  }
}

async function readUpstreamMetadata() {
  let metadata
  try {
    metadata = JSON.parse(await fs.readFile(upstreamMetadataPath, 'utf8'))
  } catch (error) {
    throw new Error(
      `Unable to read CUA upstream metadata at ${path.relative(rootDir, upstreamMetadataPath)}: ${error instanceof Error ? error.message : error}`
    )
  }

  const requiredFields = [
    'sourceKind',
    'upstreamRepo',
    'tag',
    'commit',
    'version',
    'updatedAt',
    'releaseUrl',
    'checksumsAsset',
    'checksumsSha256'
  ]
  for (const field of requiredFields) {
    if (typeof metadata[field] !== 'string' || metadata[field].length === 0) {
      throw new Error(`CUA upstream metadata is missing required string field: ${field}`)
    }
  }
  if (metadata.sourceKind !== 'upstream-release') {
    throw new Error(`CUA vendor sourceKind must be upstream-release, got ${metadata.sourceKind}`)
  }
  if (!metadata.assets || typeof metadata.assets !== 'object') {
    throw new Error('CUA upstream metadata must declare release assets')
  }
  if (!/^[a-f0-9]{64}$/.test(metadata.checksumsSha256)) {
    throw new Error('CUA upstream metadata has an invalid checksumsSha256')
  }
  for (const [assetKey, asset] of Object.entries(metadata.assets)) {
    if (!asset || typeof asset !== 'object' || !/^[a-f0-9]{64}$/.test(asset.sha256 ?? '')) {
      throw new Error(`CUA upstream metadata has an invalid sha256 for ${assetKey}`)
    }
  }
  return metadata
}

function getTarget(platform, arch, metadata) {
  const target = `${platform}/${arch}`
  const assetKey = targetAssetKeys[target]
  if (!assetKey) {
    const unsupported = metadata.unsupportedTargets ?? []
    const reason = unsupported.includes(target) ? 'unsupported' : 'unknown'
    throw new Error(`CUA plugin runtime target ${target} is ${reason}`)
  }

  const asset = metadata.assets[assetKey]
  if (!asset || typeof asset.name !== 'string') {
    throw new Error(`CUA upstream metadata is missing asset mapping for ${target}`)
  }

  return {
    target,
    assetKey,
    assetName: asset.name
  }
}

function downloadUrl(metadata, assetName) {
  return `https://github.com/trycua/cua/releases/download/${metadata.tag}/${assetName}`
}

async function downloadFile(url, outputPath) {
  if (await pathExists(outputPath)) {
    return
  }

  try {
    const response = await fetch(url)
    if (!response.ok) {
      throw new Error(`Failed to download ${url}: ${response.status} ${response.statusText}`)
    }
    const buffer = Buffer.from(await response.arrayBuffer())
    await fs.mkdir(path.dirname(outputPath), { recursive: true })
    await fs.writeFile(outputPath, buffer)
  } catch (error) {
    await fs.rm(outputPath, { force: true })
    throw error
  }
}

async function sha256File(filePath) {
  const hash = createHash('sha256')
  hash.update(await fs.readFile(filePath))
  return hash.digest('hex')
}

function parseChecksums(contents) {
  const checksums = new Map()
  for (const line of contents.split(/\r?\n/)) {
    const match = line.trim().match(/^([a-f0-9]{64})\s+(.+)$/i)
    if (match) {
      checksums.set(match[2].trim(), match[1].toLowerCase())
    }
  }
  return checksums
}

async function verifyChecksum(checksumsPath, assetPath, assetName) {
  const checksums = parseChecksums(await fs.readFile(checksumsPath, 'utf8'))
  const expected = checksums.get(assetName)
  if (!expected) {
    await fs.rm(checksumsPath, { force: true })
    throw new Error(`checksums.txt does not contain ${assetName}`)
  }
  const actual = await sha256File(assetPath)
  if (actual !== expected) {
    await fs.rm(assetPath, { force: true })
    throw new Error(`Checksum mismatch for ${assetName}. Expected ${expected}, got ${actual}`)
  }
}

async function verifyPinnedChecksum(filePath, expectedHash, label) {
  const actual = await sha256File(filePath)
  if (actual !== expectedHash) {
    await fs.rm(filePath, { force: true })
    throw new Error(`Checksum mismatch for ${label}. Expected ${expectedHash}, got ${actual}`)
  }
}

async function extractArchive(archivePath, outputDir) {
  await fs.rm(outputDir, { recursive: true, force: true })
  await fs.mkdir(outputDir, { recursive: true })
  if (archivePath.endsWith('.zip')) {
    const files = unzipSync(new Uint8Array(await fs.readFile(archivePath)))
    for (const [relativePath, content] of Object.entries(files)) {
      if (relativePath.endsWith('/')) {
        continue
      }
      const normalized = relativePath.replace(/\\/g, '/')
      if (normalized.startsWith('/') || normalized.includes('..') || /^[A-Za-z]:/.test(normalized)) {
        throw new Error(`Unsafe CUA release archive path: ${relativePath}`)
      }
      const outputPath = path.resolve(outputDir, ...normalized.split('/').filter(Boolean))
      const relativeToRoot = path.relative(outputDir, outputPath)
      if (relativeToRoot.startsWith('..') || path.isAbsolute(relativeToRoot)) {
        throw new Error(`CUA release archive path escapes extraction root: ${relativePath}`)
      }
      await fs.mkdir(path.dirname(outputPath), { recursive: true })
      await fs.writeFile(outputPath, Buffer.from(content))
    }
    return
  }

  ensureTool('tar', ['--version'])
  run('tar', ['-xzf', archivePath, '-C', outputDir])
}

async function collectFiles(dir) {
  const entries = await fs.readdir(dir, { withFileTypes: true })
  const files = []
  for (const entry of entries) {
    const entryPath = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      files.push(...(await collectFiles(entryPath)))
    } else if (entry.isFile()) {
      files.push(entryPath)
    }
  }
  return files
}

async function findFirst(root, predicate) {
  const files = await collectFiles(root)
  return files.find(predicate)
}

export async function buildDarwinRuntime(outputDir, targetArch) {
  if (process.platform !== 'darwin' || !['arm64', 'x64'].includes(targetArch)) {
    throw new Error('DeepChat Computer Use requires a macOS build host and arm64 or x64')
  }
  const source = path.join(pluginDir, 'build', 'macos')
  const manifest = JSON.parse(await fs.readFile(path.join(source, 'manifest.json'), 'utf8'))
  const version = manifest.runtime.adapterContract.driverVersion
  const contents = path.join(outputDir, darwinHelperAppDirName, 'Contents')
  const binary = path.join(contents, 'MacOS', darwinHelperBinaryName)
  const arch = targetArch === 'x64' ? 'x86_64' : targetArch
  const sources = (await fs.readdir(source))
    .filter((name) => name.endsWith('.swift'))
    .sort()
    .map((name) => path.join(source, name))
  await fs.mkdir(path.dirname(binary), { recursive: true })
  run('xcrun', [
    '--sdk',
    'macosx',
    'swiftc',
    '-O',
    '-parse-as-library',
    '-target',
    `${arch}-apple-macosx14.0`,
    ...sources,
    '-o',
    binary
  ])
  await fs.writeFile(path.join(contents, 'Info.plist'), `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
  <dict>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleName</key><string>${darwinHelperBundleName}</string>
    <key>CFBundleDisplayName</key><string>${darwinHelperBundleName}</string>
    <key>CFBundleIdentifier</key><string>${darwinHelperBundleIdentifier}</string>
    <key>CFBundleExecutable</key><string>${darwinHelperBinaryName}</string>
    <key>CFBundleShortVersionString</key><string>${version}</string>
    <key>CFBundleVersion</key><string>${version}</string>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <key>LSUIElement</key><true/>
  </dict>
</plist>
`)
  return version
}

export async function stageWindowsRuntime(extractDir, runtimeDir) {
  const driver = await findFirst(extractDir, (file) => path.basename(file) === 'cua-driver.exe')
  if (!driver) {
    throw new Error('CUA Windows archive is missing cua-driver.exe')
  }
  await fs.copyFile(driver, path.join(runtimeDir, 'cua-driver.exe'))
  await fs.rm(path.join(runtimeDir, 'cua-driver-uia.exe'), { force: true })
}

async function stageLinuxRuntime(extractDir, runtimeDir) {
  const driver = await findFirst(
    extractDir,
    (file) => path.basename(file) === 'cua-driver' && !file.endsWith('.exe')
  )
  if (!driver) {
    throw new Error('CUA Linux archive is missing cua-driver')
  }
  const target = path.join(runtimeDir, 'cua-driver')
  await fs.copyFile(driver, target)
  await fs.chmod(target, 0o755)
}

async function stageRuntime(targetPlatform, targetArch, extractDir) {
  const runtimeDir = path.join(pluginDir, 'runtime', targetPlatform, targetArch)
  await fs.rm(runtimeDir, { recursive: true, force: true })
  await fs.mkdir(runtimeDir, { recursive: true })

  if (targetPlatform === 'darwin') {
    await fs.rm(`${runtimeDir}.dev.sha256`, { force: true })
    await fs.cp(
      path.join(extractDir, darwinHelperAppDirName),
      path.join(runtimeDir, darwinHelperAppDirName),
      { recursive: true }
    )
  } else if (targetPlatform === 'win32') {
    await stageWindowsRuntime(extractDir, runtimeDir)
  } else if (targetPlatform === 'linux') {
    await stageLinuxRuntime(extractDir, runtimeDir)
  } else {
    throw new Error(`Unsupported CUA runtime platform: ${targetPlatform}`)
  }

  const executable = path.join(runtimeDir, executableByTarget[targetPlatform])
  if (!(await pathExists(executable))) {
    throw new Error(`Staged CUA runtime is missing executable: ${executable}`)
  }
  if (targetPlatform !== 'win32') {
    await fs.chmod(executable, 0o755)
  }
  return { runtimeDir, executable }
}

function canRunTarget(targetPlatform, targetArch) {
  return process.platform === targetPlatform && process.arch === targetArch
}

function isLinuxGlibcLoaderMismatch(output) {
  return /libc\.so\.6/.test(output) && /GLIBC_\d+\.\d+/.test(output) && /not found/.test(output)
}

function smokeCheck(executable, targetPlatform, targetArch) {
  if (!canRunTarget(targetPlatform, targetArch)) {
    console.log(`Skipping CUA runtime smoke check for non-host target ${targetPlatform}/${targetArch}`)
    return
  }

  const result = spawnSync(executable, ['--version'], {
    encoding: 'utf8',
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe']
  })
  if (result.error) {
    throw result.error
  }
  if (result.status !== 0) {
    const output = `${result.stderr || ''}${result.stdout || ''}`
    if (targetPlatform === 'linux' && isLinuxGlibcLoaderMismatch(output)) {
      console.warn(
        `Skipping CUA runtime smoke check because the host glibc loader cannot execute ${targetPlatform}/${targetArch}: ${output.trim()}`
      )
      return
    }
    throw new Error(
      `CUA runtime smoke check failed with exit code ${result.status}: ${result.stderr || result.stdout}`
    )
  }
  console.log((result.stdout || result.stderr).trim())
}

export async function generateCuaToolCatalog(
  executable,
  outputPath,
  expectedVersion,
  { readCommand = read } = {}
) {
  let parsed
  try {
    parsed = JSON.parse(
      readCommand(executable, ['dump-docs', '--type', 'mcp', '--pretty'], {
        timeout: 30_000,
        windowsHide: true
      })
    )
  } catch (error) {
    throw new Error(
      `Unable to generate CUA MCP tool catalog: ${error instanceof Error ? error.message : error}`
    )
  }
  const catalog = parseCuaToolCatalog(parsed, `${executable} dump-docs --type mcp`)
  if (catalog.version !== expectedVersion) {
    throw new Error(
      `CUA MCP tool catalog version mismatch. Expected ${expectedVersion}, got ${catalog.version}`
    )
  }
  await fs.writeFile(outputPath, `${JSON.stringify(catalog, null, 2)}\n`)
  return catalog
}

function validateDarwinArchitecture(executable, targetPlatform, targetArch) {
  if (targetPlatform !== 'darwin' || process.platform !== 'darwin') {
    return
  }
  ensureTool('/usr/bin/lipo', ['-info', process.execPath])
  const expected = targetArch === 'x64' ? 'x86_64' : targetArch
  const archs = read('/usr/bin/lipo', ['-archs', executable]).split(/\s+/).filter(Boolean)
  if (!archs.includes(expected)) {
    throw new Error(`Helper arch mismatch. Expected ${expected}, got ${archs.join(', ')}`)
  }
}

export function inspectDarwinExecutable(executable, { readCommand = read } = {}) {
  return {
    rpaths: parseDarwinRpaths(readCommand('/usr/bin/otool', ['-l', executable])),
    linkedLibraries: parseDarwinLinkedLibraries(
      readCommand('/usr/bin/otool', ['-L', executable])
    )
  }
}

export function inspectDarwinArchitectures(executable, { readCommand = read } = {}) {
  const architectures = readCommand('/usr/bin/lipo', ['-archs', executable])
    .split(/\s+/)
    .filter(Boolean)
  if (
    architectures.length === 0 ||
    architectures.some((architecture) => !/^[A-Za-z0-9_]+$/.test(architecture))
  ) {
    throw new Error(`Unable to determine CUA helper architectures: ${executable}`)
  }
  return [...new Set(architectures)]
}

function assertAllowedDarwinLinkedLibraries(linkedLibraries, executable) {
  const disallowed = findDisallowedDarwinLoadPaths(linkedLibraries)
  if (disallowed.length > 0) {
    throw new Error(
      `CUA helper contains non-system linked libraries (${disallowed.join(', ')}): ${executable}`
    )
  }
}

function assertAllowedDarwinRpaths(rpaths, executable) {
  const disallowed = findDisallowedDarwinLoadPaths(rpaths)
  if (disallowed.length > 0) {
    throw new Error(
      `CUA helper still contains non-system RPATHs after sanitation (${disallowed.join(', ')}): ${executable}`
    )
  }
}

function enforceThinDarwinLoadPathContract(
  executable,
  {
    inspectExecutable = inspectDarwinExecutable,
    runCommand = run,
    initialInspection
  } = {}
) {
  const before = initialInspection ?? inspectExecutable(executable)
  assertAllowedDarwinLinkedLibraries(before.linkedLibraries, executable)

  const removedRpaths = findDisallowedDarwinLoadPaths(before.rpaths)
  for (const rpath of removedRpaths) {
    runCommand('/usr/bin/install_name_tool', ['-delete_rpath', rpath, executable])
  }

  const after = inspectExecutable(executable)
  assertAllowedDarwinLinkedLibraries(after.linkedLibraries, executable)
  assertAllowedDarwinRpaths(after.rpaths, executable)
  return { removedRpaths }
}

export function enforceDarwinLoadPathContract(
  executable,
  {
    inspectExecutable = inspectDarwinExecutable,
    inspectArchitectures = inspectDarwinArchitectures,
    ensureToolAvailable = ensureTool,
    runCommand = run,
    enforceSlice = (slicePath, initialInspection) =>
      enforceThinDarwinLoadPathContract(slicePath, {
        inspectExecutable,
        runCommand,
        initialInspection
      }),
    makeTemporaryDirectory = (prefix) => fsSync.mkdtempSync(prefix),
    readMode = (targetPath) => fsSync.statSync(targetPath).mode,
    applyMode = (targetPath, mode) => fsSync.chmodSync(targetPath, mode),
    replaceFile = (sourcePath, targetPath) => fsSync.renameSync(sourcePath, targetPath),
    removeTemporaryDirectory = (targetPath) =>
      fsSync.rmSync(targetPath, { recursive: true, force: true })
  } = {}
) {
  const initialInspection = inspectExecutable(executable)
  assertAllowedDarwinLinkedLibraries(initialInspection.linkedLibraries, executable)
  if (findDisallowedDarwinLoadPaths(initialInspection.rpaths).length === 0) {
    return { removedRpaths: [] }
  }

  ensureToolAvailable('/usr/bin/install_name_tool', ['-help'])
  ensureToolAvailable('/usr/bin/lipo', ['-info', process.execPath])
  const architectures = inspectArchitectures(executable)
  let removedRpaths
  if (architectures.length === 1) {
    removedRpaths = enforceSlice(executable, initialInspection).removedRpaths
  } else {
    const temporaryDirectory = makeTemporaryDirectory(`${executable}.load-paths-`)
    const slicePaths = []
    let sanitationError
    try {
      removedRpaths = []
      for (const architecture of architectures) {
        const slicePath = path.join(
          temporaryDirectory,
          `${architecture}-${path.basename(executable)}`
        )
        runCommand('/usr/bin/lipo', [
          '-thin',
          architecture,
          executable,
          '-output',
          slicePath
        ])
        slicePaths.push(slicePath)
        removedRpaths.push(...enforceSlice(slicePath).removedRpaths)
      }

      const rebuiltExecutable = path.join(temporaryDirectory, path.basename(executable))
      runCommand('/usr/bin/lipo', ['-create', ...slicePaths, '-output', rebuiltExecutable])
      const rebuiltInspection = inspectExecutable(rebuiltExecutable)
      assertAllowedDarwinLinkedLibraries(
        rebuiltInspection.linkedLibraries,
        rebuiltExecutable
      )
      assertAllowedDarwinRpaths(rebuiltInspection.rpaths, rebuiltExecutable)
      const rebuiltArchitectures = inspectArchitectures(rebuiltExecutable)
      if (
        rebuiltArchitectures.length !== architectures.length ||
        architectures.some(
          (architecture) => !rebuiltArchitectures.includes(architecture)
        )
      ) {
        throw new Error(
          `CUA helper architecture set changed during sanitation: ${architectures.join(', ')} -> ${rebuiltArchitectures.join(', ')}`
        )
      }
      applyMode(rebuiltExecutable, readMode(executable) & 0o777)
      replaceFile(rebuiltExecutable, executable)
    } catch (error) {
      sanitationError = error
    }
    try {
      removeTemporaryDirectory(temporaryDirectory)
    } catch (cleanupError) {
      if (sanitationError) {
        throw new AggregateError(
          [sanitationError, cleanupError],
          'CUA helper sanitation failed and temporary slice cleanup was incomplete'
        )
      }
      throw cleanupError
    }
    if (sanitationError) {
      throw sanitationError
    }
  }

  removedRpaths = [...new Set(removedRpaths)]
  if (removedRpaths.length > 0) {
    console.info(`Removed CUA helper build-machine RPATHs: ${removedRpaths.join(', ')}`)
  }
  return { removedRpaths }
}

async function signDarwinHelper(runtimeDir, targetPlatform, packagePurpose) {
  if (targetPlatform !== 'darwin' || process.platform !== 'darwin') {
    return null
  }
  ensureTool('codesign', ['--version'])
  const helperAppPath = path.join(runtimeDir, darwinHelperAppDirName)
  const entitlementsPath = path.join(pluginDir, 'build', 'entitlements.plist')
  return signMacHelper({
    appPath: helperAppPath,
    entitlementsPath,
    purpose: packagePurpose,
    cwd: rootDir
  })
}

async function darwinDevFingerprint() {
  const inputs = [
    fileURLToPath(import.meta.url),
    ...[
      'sign-cua-helper.mjs',
      'cua-macos-contract.mjs',
      'cua-tool-catalog-contract.mjs',
      'package-plugin.mjs',
      'macos-release-contract.mjs',
      'ci/package-contract.mjs',
      'ci/verify-cua-macos-helper.mjs'
    ].map((name) => path.join(__dirname, name)),
    path.join(pluginDir, 'plugin.json'),
    path.join(pluginDir, 'build/entitlements.plist'),
    ...(await collectFiles(path.join(pluginDir, 'build/macos'))).sort()
  ]
  const hash = createHash('sha256')
  for (const file of inputs) {
    hash.update(path.relative(rootDir, file)).update('\0')
    hash.update(createHash('sha256').update(await fs.readFile(file)).digest())
  }
  return hash.digest('hex')
}

function verifyDarwinCodesignContract(helperAppPath, macosContract) {
  execFileSync('/usr/bin/codesign', ['--verify', '--deep', '--strict', '--verbose=2', helperAppPath], {
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe']
  })
  const display = spawnSync('/usr/bin/codesign', ['--display', '--verbose=4', helperAppPath], {
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe']
  })
  if (display.status !== 0) {
    throw new Error(
      `codesign --display failed for ${helperAppPath}: ${(display.stderr || display.stdout || '').trim()}`
    )
  }
  const output = `${display.stdout ?? ''}\n${display.stderr ?? ''}`
  const identifierMatch = output.match(/^Identifier=(.+)$/m)
  if (!identifierMatch || identifierMatch[1].trim() !== macosContract.bundleIdentifier) {
    throw new Error(
      `Unexpected helper bundle identifier in codesign output: ${identifierMatch?.[1]?.trim() ?? 'missing'}`
    )
  }
  if (!/^CodeDirectory\b.*\bflags=.*\([^)]*\bruntime\b[^)]*\)/m.test(output)) {
    throw new Error(`Helper signature is missing hardened runtime flag: ${helperAppPath}`)
  }
  if (macosContract.signatureType === 'ad-hoc') {
    if (!/^Signature=adhoc$/m.test(output)) {
      throw new Error(`Expected ad-hoc signature for dev helper: ${helperAppPath}`)
    }
  } else {
    const teamMatch = output.match(/^TeamIdentifier=(.+)$/m)
    if (!teamMatch || teamMatch[1].trim() !== macosContract.teamId) {
      throw new Error(
        `Unexpected helper TeamIdentifier in codesign output: ${teamMatch?.[1]?.trim() ?? 'missing'}`
      )
    }
  }
}

export async function validateCachedDarwinDevRuntime({
  targetPluginDir = pluginDir,
  targetArch = process.arch,
  purpose = 'verification'
} = {}) {
  const descriptor = verifyCuaRuntimeIntegrity(targetPluginDir, {
    targetPlatform: 'darwin',
    targetArch,
    purpose
  })
  const runtimeDir = path.join(targetPluginDir, 'runtime', 'darwin', targetArch)
  const executable = path.join(runtimeDir, executableByTarget.darwin)
  validateDarwinArchitecture(executable, 'darwin', targetArch)
  const helperAppPath = path.join(runtimeDir, CUA_DARWIN_HELPER_APP_NAME)
  if (process.platform === 'darwin') {
    verifyDarwinCodesignContract(helperAppPath, descriptor.macos)
    const { entitlements, inspections } = await inspectCuaHelperBundle(helperAppPath)
    assertCuaEntitlements(entitlements)
    assertCuaMachOLoadPaths(inspections)
  }
  return descriptor
}

async function main() {
  const args = parseArgs(process.argv.slice(2))
  let devFingerprint
  if (args.has('dev')) {
    if (process.platform !== 'darwin') return
    // Source installs read the local runtime directly. A fresh checkout has no
    // executable or catalog, and switching branches can leave the old driver here.
    const runtime = path.join(pluginDir, 'runtime', 'darwin', process.arch)
    devFingerprint = await darwinDevFingerprint()
    const cached = await fs.readFile(`${runtime}.dev.sha256`, 'utf8').catch(() => null)
    if (cached === devFingerprint) {
      try {
        await validateCachedDarwinDevRuntime({
          targetPluginDir: pluginDir,
          targetArch: process.arch,
          purpose: 'verification'
        })
        return
      } catch (error) {
        console.warn(
          `Cached CUA dev runtime failed verification, rebuilding: ${
            error instanceof Error ? error.message : String(error)
          }`
        )
      }
    }
    args.set('platform', 'darwin')
    args.set('arch', process.arch)
    args.set('purpose', 'verification')
  }
  const targetPlatform = String(
    args.get('platform') ?? process.env.TARGET_PLATFORM ?? process.platform
  ).toLowerCase()
  const targetArch = String(
    args.get('arch') ?? process.env.TARGET_ARCH ?? process.arch
  ).toLowerCase()
  const packagePurpose = args.get('purpose')
  if (!canRunTarget(targetPlatform, targetArch)) {
    throw new Error(
      `CUA MCP tool catalog must be generated on its native target; host is ${process.platform}/${process.arch}, target is ${targetPlatform}/${targetArch}`
    )
  }
  const workRoot = await fs.mkdtemp(path.join(os.tmpdir(), 'deepchat-cua-plugin-'))
  const extractDir = path.join(workRoot, 'extract')
  let buildError
  try {
    let version
    if (targetPlatform === 'darwin') {
      version = await buildDarwinRuntime(extractDir, targetArch)
    } else {
      const metadata = await readUpstreamMetadata()
      const target = getTarget(targetPlatform, targetArch, metadata)
      version = metadata.version
      const cacheDir = process.env.DEEPCHAT_CUA_DOWNLOAD_CACHE
        ? path.resolve(process.env.DEEPCHAT_CUA_DOWNLOAD_CACHE)
        : path.join(os.tmpdir(), 'deepchat-cua-driver-cache', metadata.tag)
      const assetPath = path.join(cacheDir, target.assetName)
      const checksumsPath = path.join(cacheDir, metadata.checksumsAsset)

      await downloadFile(downloadUrl(metadata, metadata.checksumsAsset), checksumsPath)
      await verifyPinnedChecksum(
        checksumsPath,
        metadata.checksumsSha256,
        metadata.checksumsAsset
      )
      await downloadFile(downloadUrl(metadata, target.assetName), assetPath)
      await verifyPinnedChecksum(assetPath, metadata.assets[target.assetKey].sha256, target.assetName)
      await verifyChecksum(checksumsPath, assetPath, target.assetName)
      await extractArchive(assetPath, extractDir)
    }

    const { runtimeDir, executable } = await stageRuntime(targetPlatform, targetArch, extractDir)
    validateDarwinArchitecture(executable, targetPlatform, targetArch)
    if (targetPlatform === 'darwin' && process.platform === 'darwin') {
      enforceDarwinLoadPathContract(executable)
    }
    const signingResult = await signDarwinHelper(runtimeDir, targetPlatform, packagePurpose)
    smokeCheck(executable, targetPlatform, targetArch)
    await generateCuaToolCatalog(
      executable,
      path.join(runtimeDir, 'tool-catalog.json'),
      version
    )
    const stat = await fs.stat(executable)
    if (stat.size === 0) {
      throw new Error('Staged CUA runtime is invalid')
    }
    const { descriptorPath } = writeCuaRuntimeIntegrityDescriptor(pluginDir, {
      targetPlatform,
      targetArch,
      purpose: signingResult?.purpose ?? packagePurpose
    })
    // Keep dev bookkeeping outside the runtime's exact integrity file set.
    if (devFingerprint) await fs.writeFile(`${runtimeDir}.dev.sha256`, devFingerprint)
    console.log(
      `Generated CUA runtime integrity descriptor: ${path.relative(rootDir, descriptorPath)}`
    )

    const relativeRuntimePath = path.relative(rootDir, runtimeDir)
    console.log(`Computer Use ${version} staged at ${relativeRuntimePath}`)
  } catch (error) {
    buildError = error
  }

  try {
    await fs.rm(workRoot, { recursive: true, force: true })
  } catch (cleanupError) {
    if (buildError) {
      throw new AggregateError(
        [buildError, cleanupError],
        'CUA runtime build failed and temporary workspace cleanup was incomplete'
      )
    }
    throw cleanupError
  }
  if (buildError) {
    throw buildError
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error instanceof Error ? error.message : error)
    process.exit(1)
  })
}

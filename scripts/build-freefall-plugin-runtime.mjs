import { execFileSync, spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import fs from 'node:fs/promises'
import fsSync from 'node:fs'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import {
  FREEFALL_DARWIN_HELPER_APP_NAME,
  FREEFALL_DARWIN_HELPER_BUNDLE_IDENTIFIER,
  FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME,
  findDisallowedDarwinLoadPaths,
  parseDarwinLinkedLibraries,
  parseDarwinRpaths
} from './freefall-macos-contract.mjs'
import { signMacHelper } from './sign-macos-helper.mjs'
import {
  assertUnlinkedRuntimeDirectories,
  verifyComputerUseRuntimeIntegrity,
  writeComputerUseRuntimeIntegrityDescriptor
} from './package-plugin.mjs'
import {
  assertFreefallEntitlements,
  assertFreefallMachOLoadPaths,
  inspectFreefallHelperBundle
} from './ci/verify-freefall-macos-helper.mjs'
import {
  ensureTool,
  generateComputerUseToolCatalog,
  parseArgs,
  read,
  rootDir,
  run,
  withBuildDirectory
} from './computer-use-runtime-build.mjs'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const pluginDir = process.env.DEEPCHAT_FREEFALL_PLUGIN_DIR
  ? path.resolve(process.env.DEEPCHAT_FREEFALL_PLUGIN_DIR)
  : path.join(rootDir, 'plugins', 'freefall')

export const darwinHelperAppDirName = FREEFALL_DARWIN_HELPER_APP_NAME
export const darwinHelperBinaryName = FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME
export const darwinHelperBundleIdentifier = FREEFALL_DARWIN_HELPER_BUNDLE_IDENTIFIER
const darwinHelperBundleName = 'DeepChat Freefall'

const helperExecutablePath = path.join(darwinHelperAppDirName, 'Contents', 'MacOS', darwinHelperBinaryName)

async function listSwiftSources(sourceDir) {
  const sources = []
  for (const entry of await fs.readdir(sourceDir, { withFileTypes: true })) {
    if (!entry.name.endsWith('.swift')) continue
    const filename = path.join(sourceDir, entry.name)
    if (!entry.isFile()) throw new Error(`Expected a regular Swift source file: ${filename}`)
    sources.push(filename)
  }
  return sources.sort()
}

export async function buildDarwinRuntime(outputDir, targetArch, sources, targetPluginDir = pluginDir) {
  if (process.platform !== 'darwin' || !['arm64', 'x64'].includes(targetArch)) {
    throw new Error('DeepChat Freefall requires a macOS build host and arm64 or x64')
  }
  const manifest = JSON.parse(await fs.readFile(path.join(targetPluginDir, 'plugin.json'), 'utf8'))
  const version = manifest.runtime.adapterContract.driverVersion
  const contents = path.join(outputDir, darwinHelperAppDirName, 'Contents')
  const binary = path.join(contents, 'MacOS', darwinHelperBinaryName)
  const arch = targetArch === 'x64' ? 'x86_64' : targetArch
  const inputs = sources ?? (await listSwiftSources(path.join(targetPluginDir, 'build', 'macos')))
  await fs.mkdir(path.dirname(binary), { recursive: true })
  run('xcrun', [
    '--sdk',
    'macosx',
    'swiftc',
    '-O',
    '-parse-as-library',
    '-target',
    `${arch}-apple-macosx14.0`,
    ...inputs,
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

function validateDarwinArchitecture(executable, targetArch) {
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
    throw new Error(`Unable to determine Freefall helper architectures: ${executable}`)
  }
  return [...new Set(architectures)]
}

function assertAllowedDarwinLinkedLibraries(linkedLibraries, executable) {
  const disallowed = findDisallowedDarwinLoadPaths(linkedLibraries)
  if (disallowed.length > 0) {
    throw new Error(
      `Freefall helper contains non-system linked libraries (${disallowed.join(', ')}): ${executable}`
    )
  }
}

function assertAllowedDarwinRpaths(rpaths, executable) {
  const disallowed = findDisallowedDarwinLoadPaths(rpaths)
  if (disallowed.length > 0) {
    throw new Error(
      `Freefall helper still contains non-system RPATHs after sanitation (${disallowed.join(', ')}): ${executable}`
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
          `Freefall helper architecture set changed during sanitation: ${architectures.join(', ')} -> ${rebuiltArchitectures.join(', ')}`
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
          'Freefall helper sanitation failed and temporary slice cleanup was incomplete'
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
    console.info(`Removed Freefall helper build-machine RPATHs: ${removedRpaths.join(', ')}`)
  }
  return { removedRpaths }
}

async function signDarwinHelper(runtimeDir, packagePurpose, targetPluginDir) {
  ensureTool('codesign', ['--version'])
  const helperAppPath = path.join(runtimeDir, darwinHelperAppDirName)
  const entitlementsPath = path.join(targetPluginDir, 'build', 'entitlements.plist')
  return signMacHelper({
    appPath: helperAppPath,
    label: 'Freefall helper',
    entitlementsPath,
    purpose: packagePurpose,
    cwd: rootDir
  })
}

async function snapshotBuildInputs(buildDir) {
  const sourceDir = path.join(pluginDir, 'build', 'macos')
  const stagedSourceDir = path.join(buildDir, 'build', 'macos')
  const sources = []
  await fs.mkdir(stagedSourceDir, { recursive: true })
  for (const file of await listSwiftSources(sourceDir)) {
    const handle = await fs.open(file, fsSync.constants.O_RDONLY | fsSync.constants.O_NOFOLLOW)
    try {
      if (!(await handle.stat()).isFile()) {
        throw new Error(`Expected a regular Swift source file: ${file}`)
      }
      const stagedFile = path.join(stagedSourceDir, path.basename(file))
      await fs.writeFile(stagedFile, await handle.readFile())
      sources.push(stagedFile)
    } finally {
      await handle.close()
    }
  }
  for (const file of ['build/entitlements.plist', 'plugin.json']) {
    await fs.copyFile(path.join(pluginDir, file), path.join(buildDir, file))
  }
  return sources
}

async function darwinDevFingerprint(buildDir, sources) {
  const scripts = [
    path.basename(fileURLToPath(import.meta.url)),
    'sign-macos-helper.mjs',
    'freefall-macos-contract.mjs',
    'computer-use-tool-catalog-contract.mjs',
    'computer-use-runtime-build.mjs',
    'package-plugin.mjs',
    'macos-release-contract.mjs',
    'ci/package-contract.mjs',
    'ci/verify-freefall-macos-helper.mjs'
  ]
  const pluginFiles = [
    'plugin.json',
    'build/entitlements.plist',
    ...sources.map((file) => path.relative(buildDir, file))
  ]
  const hash = createHash('sha256')
  for (const [dir, files] of [[__dirname, scripts], [buildDir, pluginFiles]]) {
    for (const file of files) {
      hash.update(file).update('\0')
      hash.update(createHash('sha256').update(await fs.readFile(path.join(dir, file))).digest())
    }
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

export async function validateDarwinRuntime({
  targetPluginDir = pluginDir,
  targetArch = process.arch,
  purpose = 'verification'
} = {}) {
  const descriptor = verifyComputerUseRuntimeIntegrity(targetPluginDir, {
    targetPlatform: 'darwin',
    targetArch,
    purpose
  })
  const runtimeDir = path.join(targetPluginDir, 'runtime', 'darwin', targetArch)
  const executable = path.join(runtimeDir, helperExecutablePath)
  const helperAppPath = path.join(runtimeDir, FREEFALL_DARWIN_HELPER_APP_NAME)
  if (process.platform === 'darwin') {
    validateDarwinArchitecture(executable, targetArch)
    verifyDarwinCodesignContract(helperAppPath, descriptor.macos)
    const { entitlements, inspections } = await inspectFreefallHelperBundle(helperAppPath)
    assertFreefallEntitlements(entitlements)
    assertFreefallMachOLoadPaths(inspections)
  }
  return descriptor
}

// Cache readers and publishers must observe one runtime/fingerprint pair. Darwin releases
// the directory's O_EXLOCK on close or process exit, including failed builds.
async function withDarwinRuntimeLock(runtimeDir, action) {
  const DARWIN_O_EXLOCK = 0x20
  const flags = fsSync.constants.O_RDONLY | fsSync.constants.O_NOFOLLOW | DARWIN_O_EXLOCK
  const lock = await fs.open(path.dirname(runtimeDir), flags)
  try {
    assertUnlinkedRuntimeDirectories(pluginDir, 'darwin')
    return await action()
  } finally {
    await lock.close()
  }
}

async function publishDarwinRuntime(stagedRuntime, runtimeDir, devFingerprint, buildDir) {
  const fingerprintPath = `${runtimeDir}.dev.sha256`
  const stagedFingerprint = path.join(buildDir, 'fingerprint')
  if (devFingerprint) await fs.writeFile(stagedFingerprint, devFingerprint)
  const previousRuntime = `${buildDir}.previous`
  await withDarwinRuntimeLock(runtimeDir, async () => {
    const hadRuntime = fsSync.lstatSync(runtimeDir, { throwIfNoEntry: false }) !== undefined
    if (hadRuntime) await fs.rename(runtimeDir, previousRuntime)
    let installed = false
    try {
      await fs.rename(stagedRuntime, runtimeDir)
      installed = true
      if (devFingerprint) await fs.rename(stagedFingerprint, fingerprintPath)
      else await fs.rm(fingerprintPath, { force: true })
    } catch (error) {
      // The previous fingerprint is untouched until its replacement succeeds.
      try {
        if (installed) await fs.rename(runtimeDir, stagedRuntime)
        if (hadRuntime) await fs.rename(previousRuntime, runtimeDir)
      } catch (rollbackError) {
        throw new AggregateError(
          [error, rollbackError],
          `Freefall rollback failed: ${previousRuntime}`
        )
      }
      throw error
    }
    if (hadRuntime) await fs.rm(previousRuntime, { recursive: true, force: true })
  })
}

async function canReuseDarwinRuntime(runtimeDir, targetArch, fingerprint) {
  return withDarwinRuntimeLock(runtimeDir, async () => {
    const cached = await fs.readFile(`${runtimeDir}.dev.sha256`, 'utf8').catch(() => null)
    if (cached !== fingerprint) return false
    try {
      await validateDarwinRuntime({ targetArch, purpose: 'verification' })
      return true
    } catch (error) {
      const reason = error instanceof Error ? error.message : String(error)
      console.warn(`Cached Freefall dev runtime failed verification, rebuilding: ${reason}`)
      return false
    }
  })
}

async function main() {
  const args = parseArgs(process.argv.slice(2))
  if (args.has('dev')) {
    if (process.platform !== 'darwin' || !['arm64', 'x64'].includes(process.arch)) return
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
  if (targetPlatform !== 'darwin' || process.platform !== 'darwin' || process.arch !== targetArch) {
    throw new Error(
      `Freefall MCP tool catalog must be generated on its native target; host is ${process.platform}/${process.arch}, target is ${targetPlatform}/${targetArch}`
    )
  }
  const platformDir = path.join(pluginDir, 'runtime', 'darwin')
  const runtimeDir = path.join(platformDir, targetArch)
  assertUnlinkedRuntimeDirectories(pluginDir, 'darwin')
  await fs.mkdir(platformDir, { recursive: true })
  // Build on the destination filesystem so publication and rollback only need renames.
  await withBuildDirectory(
    'freefall',
    async (buildDir) => {
      const stagedRuntime = path.join(buildDir, 'runtime', 'darwin', targetArch)
      const sources = await snapshotBuildInputs(buildDir)
      const devFingerprint = args.has('dev') ? await darwinDevFingerprint(buildDir, sources) : null
      if (devFingerprint && (await canReuseDarwinRuntime(runtimeDir, targetArch, devFingerprint))) {
        return
      }
      for (const entry of await fs.readdir(pluginDir)) {
        if (entry !== 'runtime' && entry !== 'build' && entry !== 'plugin.json') {
          await fs.cp(path.join(pluginDir, entry), path.join(buildDir, entry), { recursive: true })
        }
      }
      const version = await buildDarwinRuntime(stagedRuntime, targetArch, sources, buildDir)
      const executable = path.join(stagedRuntime, helperExecutablePath)
      validateDarwinArchitecture(executable, targetArch)
      enforceDarwinLoadPathContract(executable)
      const { purpose } = await signDarwinHelper(stagedRuntime, packagePurpose, buildDir)
      run(executable, ['--version'])
      await generateComputerUseToolCatalog(
        executable,
        path.join(stagedRuntime, 'tool-catalog.json'),
        version
      )
      writeComputerUseRuntimeIntegrityDescriptor(buildDir, { targetPlatform, targetArch, purpose })
      await validateDarwinRuntime({ targetPluginDir: buildDir, targetArch, purpose })
      await publishDarwinRuntime(stagedRuntime, runtimeDir, devFingerprint, buildDir)
      console.log(`Freefall ${version} staged at ${path.relative(rootDir, runtimeDir)}`)
    },
    platformDir
  )
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error instanceof Error ? error.message : error)
    process.exit(1)
  })
}

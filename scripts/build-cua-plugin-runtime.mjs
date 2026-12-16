import { spawnSync } from 'node:child_process'
import { createHash, randomUUID } from 'node:crypto'
import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { pathToFileURL } from 'node:url'
import { unzipSync } from 'fflate'
import {
  collectFiles,
  ensureTool,
  generateComputerUseToolCatalog,
  parseArgs,
  rootDir,
  run,
  withBuildDirectory
} from './computer-use-runtime-build.mjs'
import {
  assertUnlinkedRuntimeDirectories,
  verifyComputerUseRuntimeIntegrity,
  writeComputerUseRuntimeIntegrityDescriptor
} from './package-plugin.mjs'

const pluginDir = process.env.DEEPCHAT_CUA_PLUGIN_DIR
  ? path.resolve(process.env.DEEPCHAT_CUA_PLUGIN_DIR)
  : path.join(rootDir, 'plugins', 'cua')
const vendorRoot = process.env.DEEPCHAT_CUA_VENDOR_ROOT
  ? path.resolve(process.env.DEEPCHAT_CUA_VENDOR_ROOT)
  : path.join(pluginDir, 'vendor', 'cua-driver')
const upstreamMetadataPath = path.join(vendorRoot, 'upstream.json')
const helperBinaryName = 'cua-driver'

const targetAssetKeys = {
  'win32/x64': 'windows-x64',
  'win32/arm64': 'windows-arm64',
  'linux/x64': 'linux-x64'
}

const executableByTarget = {
  win32: `${helperBinaryName}.exe`,
  linux: helperBinaryName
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

async function findFirst(root, predicate) {
  const files = await collectFiles(root)
  return files.find(predicate)
}

export async function stageWindowsRuntime(extractDir, runtimeDir) {
  const driver = await findFirst(extractDir, (file) => path.basename(file) === 'cua-driver.exe')
  if (!driver) {
    throw new Error('CUA Windows archive is missing cua-driver.exe')
  }
  await fs.copyFile(driver, path.join(runtimeDir, 'cua-driver.exe'))
  await fs.rm(path.join(runtimeDir, 'cua-driver-uia.exe'), { force: true })
  return driver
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
  return driver
}

async function stageRuntime(targetPlatform, targetArch, extractDir) {
  const runtimeDir = path.join(pluginDir, 'runtime', targetPlatform, targetArch)
  assertUnlinkedRuntimeDirectories(pluginDir, targetPlatform)
  await fs.rm(runtimeDir, { recursive: true, force: true })
  await fs.mkdir(runtimeDir, { recursive: true })
  const sourceExecutable =
    targetPlatform === 'win32'
      ? await stageWindowsRuntime(extractDir, runtimeDir)
      : await stageLinuxRuntime(extractDir, runtimeDir)

  const executable = path.join(runtimeDir, executableByTarget[targetPlatform])
  if (!(await pathExists(executable))) {
    throw new Error(`Staged CUA runtime is missing executable: ${executable}`)
  }
  if (targetPlatform !== 'win32') {
    await fs.chmod(executable, 0o755)
  }
  return { runtimeDir, executable, sourceExecutable }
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

async function main() {
  const args = parseArgs(process.argv.slice(2))
  if (args.has('dev')) {
    if (!targetAssetKeys[`${process.platform}/${process.arch}`]) return
    args.set('platform', process.platform)
    args.set('arch', process.arch)
  }
  const targetPlatform = String(
    args.get('platform') ?? process.env.TARGET_PLATFORM ?? process.platform
  ).toLowerCase()
  const targetArch = String(
    args.get('arch') ?? process.env.TARGET_ARCH ?? process.arch
  ).toLowerCase()
  if (!['win32', 'linux'].includes(targetPlatform)) {
    throw new Error(`CUA only supports Windows and Linux, received ${targetPlatform}`)
  }
  if (!canRunTarget(targetPlatform, targetArch)) {
    throw new Error(
      `CUA MCP tool catalog must be generated on its native target; host is ${process.platform}/${process.arch}, target is ${targetPlatform}/${targetArch}`
    )
  }
  const metadata = await readUpstreamMetadata()
  const target = getTarget(targetPlatform, targetArch, metadata)
  const version = metadata.version
  const assetHash = metadata.assets[target.assetKey].sha256
  const stampPath = path.join(pluginDir, 'runtime', targetPlatform, `${targetArch}.dev.sha256`)
  const stamp = (binaryHash) => [metadata.checksumsSha256, assetHash, binaryHash].join('\n')
  if (args.has('dev')) {
    assertUnlinkedRuntimeDirectories(pluginDir, targetPlatform, targetArch)
    try {
      const descriptor = verifyComputerUseRuntimeIntegrity(pluginDir, {
        targetPlatform,
        targetArch
      })
      const cachedStamp = await fs.readFile(stampPath, 'utf8')
      if (
        descriptor.runtimeVersion === version &&
        cachedStamp === stamp(descriptor.files[descriptor.binaryPath])
      ) {
        return
      }
    } catch (error) {
      console.log(`Preparing local CUA runtime: ${error instanceof Error ? error.message : error}`)
    }
  }
  await withBuildDirectory('cua', async (workRoot) => {
    const extractDir = path.join(workRoot, 'extract')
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
    await verifyPinnedChecksum(assetPath, assetHash, target.assetName)
    await verifyChecksum(checksumsPath, assetPath, target.assetName)
    await extractArchive(assetPath, extractDir)
    const { runtimeDir, executable, sourceExecutable } = await stageRuntime(
      targetPlatform,
      targetArch,
      extractDir
    )
    smokeCheck(executable, targetPlatform, targetArch)
    await generateComputerUseToolCatalog(
      executable,
      path.join(runtimeDir, 'tool-catalog.json'),
      version
    )
    const stat = await fs.stat(executable)
    if (stat.size === 0) {
      throw new Error('Staged CUA runtime is invalid')
    }
    const { descriptorPath } = writeComputerUseRuntimeIntegrityDescriptor(pluginDir, {
      targetPlatform,
      targetArch
    })
    console.log(
      `Generated CUA runtime integrity descriptor: ${path.relative(rootDir, descriptorPath)}`
    )

    if (args.has('dev')) {
      const temporaryStamp = `${stampPath}.${randomUUID()}.tmp`
      try {
        const binaryHash = await sha256File(sourceExecutable)
        await fs.writeFile(temporaryStamp, stamp(binaryHash), { flag: 'wx' })
        await fs.rename(temporaryStamp, stampPath)
      } finally {
        await fs.rm(temporaryStamp, { force: true })
      }
    }
    const relativeRuntimePath = path.relative(rootDir, runtimeDir)
    console.log(`Computer Use ${version} staged at ${relativeRuntimePath}`)
  })
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error instanceof Error ? error.message : error)
    process.exit(1)
  })
}

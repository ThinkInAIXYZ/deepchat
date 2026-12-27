import fs from 'node:fs'
import path from 'node:path'
import { createHash, randomUUID } from 'node:crypto'
import { pathToFileURL } from 'node:url'
import { isDeepStrictEqual } from 'node:util'
import { zipSync } from 'fflate'
import { readComputerUseToolCatalog } from './computer-use-tool-catalog-contract.mjs'
import {
  FREEFALL_DARWIN_ALLOWED_ENTITLEMENTS,
  FREEFALL_DARWIN_HELPER_APP_NAME,
  FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME,
  FREEFALL_DARWIN_HELPER_BUNDLE_IDENTIFIER
} from './freefall-macos-contract.mjs'

const OFFICIAL_PLUGIN_SOURCE = 'deepchat-official'
const FREEFALL_HELPER_BINARY = `${FREEFALL_DARWIN_HELPER_APP_NAME}/Contents/MacOS/${FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME}`
const FREEFALL_PLUGIN_ID = 'com.deepchat.plugins.freefall'
const CUA_PLUGIN_ID = 'com.deepchat.plugins.cua'
const INTEGRITY_DESCRIPTOR_NAME = 'integrity.json'
const CUA_EMBEDDED_ADAPTER_CONTRACT = Object.freeze({
  hostBundleId: 'com.wefonk.deepchat',
  driverVersion: '0.19.2',
  contractVersion: '0.6.0',
  toolsListSchemaVersion: '1',
  capabilityVersion: '1',
  mcpProtocolVersion: '2025-06-18'
})
const CUA_PLATFORM_SPECIFIC_TOOL_PLATFORMS = Object.freeze({
  debug_window_info: Object.freeze(['win32']),
  mouse_button_down: Object.freeze(['linux']),
  mouse_button_up: Object.freeze(['linux']),
  mouse_drag: Object.freeze(['linux']),
  parallel_mouse_drag: Object.freeze(['linux'])
})

function fail(message) {
  console.error(message)
  process.exitCode = 1
}

function flatRecordEquals(actual, expected) {
  if (!actual || typeof actual !== 'object' || Array.isArray(actual)) {
    return false
  }
  const actualKeys = Object.keys(actual).sort()
  const expectedKeys = Object.keys(expected).sort()
  return (
    actualKeys.length === expectedKeys.length &&
    actualKeys.every(
      (key, index) => key === expectedKeys[index] && actual[key] === expected[key]
    )
  )
}

function parseArgs(argv) {
  const environmentPurpose = process.env.PACKAGE_PURPOSE || null
  const args = {
    validateOnly: false,
    outDir: path.resolve('dist', 'plugins'),
    pluginDir: null,
    releaseVersionFromRoot: false,
    version: null,
    targetPlatform: process.env.TARGET_PLATFORM ?? process.platform,
    targetArch: process.env.TARGET_ARCH ?? process.arch,
    purpose: environmentPurpose
  }

  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index]
    if (arg === '--validate') {
      args.validateOnly = true
      continue
    }
    if (arg === '--out') {
      args.outDir = path.resolve(argv[index + 1] || '')
      index += 1
      continue
    }
    if (arg === '--release-version-from-root') {
      args.releaseVersionFromRoot = true
      continue
    }
    if (arg === '--version') {
      args.version = argv[index + 1] || ''
      index += 1
      continue
    }
    if (arg === '--target-platform') {
      args.targetPlatform = argv[index + 1] || ''
      index += 1
      continue
    }
    if (arg === '--target-arch') {
      args.targetArch = argv[index + 1] || ''
      index += 1
      continue
    }
    if (arg === '--purpose') {
      args.purpose = argv[index + 1] || ''
      index += 1
      continue
    }
    if (!args.pluginDir) {
      args.pluginDir = path.resolve(arg)
    }
  }

  if (!args.pluginDir) {
    throw new Error('Usage: node scripts/package-plugin.mjs [--validate] [--out <dir>] <pluginDir>')
  }
  args.targetPlatform = String(args.targetPlatform).toLowerCase()
  args.targetArch = String(args.targetArch).toLowerCase()
  if (
    args.purpose !== null &&
    !['distribution', 'verification'].includes(args.purpose)
  ) {
    throw new Error(`Invalid package purpose: ${args.purpose || '<empty>'}`)
  }
  if (environmentPurpose && args.purpose !== environmentPurpose) {
    throw new Error(
      `Package purpose mismatch: argument=${args.purpose}, PACKAGE_PURPOSE=${environmentPurpose}`
    )
  }
  return args
}

function readRootPackageVersion() {
  return JSON.parse(fs.readFileSync(path.resolve('package.json'), 'utf8')).version
}

function assertSafeRelativePath(relativePath, label) {
  const normalized = relativePath.replace(/\\/g, '/')
  if (
    !normalized ||
    normalized.startsWith('/') ||
    normalized.includes('..') ||
    /^[A-Za-z]:/.test(normalized)
  ) {
    throw new Error(`Unsafe ${label}: ${relativePath}`)
  }
  return normalized
}

function assertFile(pluginDir, relativePath, label) {
  const normalized = assertSafeRelativePath(relativePath, label)
  const absolutePath = path.resolve(pluginDir, ...normalized.split('/').filter(Boolean))
  const relativeToRoot = path.relative(pluginDir, absolutePath)
  if (relativeToRoot.startsWith('..') || path.isAbsolute(relativeToRoot)) {
    throw new Error(`${label} escapes plugin root: ${relativePath}`)
  }
  if (!fs.existsSync(absolutePath) || !fs.statSync(absolutePath).isFile()) {
    throw new Error(`Missing ${label}: ${relativePath}`)
  }
  return absolutePath
}

function fileExists(pluginDir, relativePath) {
  const normalized = assertSafeRelativePath(relativePath, relativePath)
  const absolutePath = path.resolve(pluginDir, ...normalized.split('/').filter(Boolean))
  const relativeToRoot = path.relative(pluginDir, absolutePath)
  if (relativeToRoot.startsWith('..') || path.isAbsolute(relativeToRoot)) {
    throw new Error(`Path escapes plugin root: ${relativePath}`)
  }
  return fs.existsSync(absolutePath)
}

function readPlistString(plistContents, key) {
  const escapedKey = key.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const match = plistContents.match(
    new RegExp(`<key>${escapedKey}</key>\\s*<string>([^<]*)</string>`)
  )
  return match?.[1]
}

function readManifest(pluginDir) {
  const manifestPath = assertFile(pluginDir, 'plugin.json', 'manifest')
  return JSON.parse(fs.readFileSync(manifestPath, 'utf8'))
}

function isComputerUsePlugin(pluginId) {
  return pluginId === CUA_PLUGIN_ID || pluginId === FREEFALL_PLUGIN_ID
}

function validateManifest(pluginDir, manifest) {
  for (const field of ['id', 'name', 'version', 'publisher']) {
    if (typeof manifest[field] !== 'string' || manifest[field].trim().length === 0) {
      throw new Error(`plugin.json field "${field}" is required`)
    }
  }

  if (manifest.source?.type !== OFFICIAL_PLUGIN_SOURCE) {
    throw new Error('Only official-source plugins can be packaged')
  }

  if (manifest.source.publisher !== manifest.publisher) {
    throw new Error('source.publisher must match publisher')
  }

  if (!Array.isArray(manifest.engines?.platforms) || manifest.engines.platforms.length === 0) {
    throw new Error('engines.platforms must declare at least one platform')
  }
  if (
    manifest.engines.targets !== undefined &&
    (!Array.isArray(manifest.engines.targets) || manifest.engines.targets.length === 0)
  ) {
    throw new Error('engines.targets must be a non-empty array when declared')
  }

  for (const skill of manifest.skills ?? []) {
    assertFile(pluginDir, skill.path, `skill ${skill.id}`)
  }

  for (const contribution of manifest.settingsContributions ?? []) {
    assertFile(pluginDir, contribution.entry, `settings entry ${contribution.id}`)
    assertFile(pluginDir, contribution.preloadTypes, `preload types ${contribution.id}`)
  }
}

function shouldSkipPackageEntry(relativePath, manifest, args) {
  if (!isComputerUsePlugin(manifest?.id)) {
    return false
  }

  const parts = relativePath.split('/')
  if (parts[0] === 'runtime' && parts[1] && parts[2]) {
    return parts[1] !== args.targetPlatform || parts[2] !== args.targetArch
  }

  return false
}

function collectFiles(pluginDir, currentDir = pluginDir, files = {}, manifest, args) {
  for (const entry of fs.readdirSync(currentDir, { withFileTypes: true })) {
    if (
      entry.isSymbolicLink() ||
      entry.name === '.DS_Store' ||
      entry.name === 'vendor' ||
      entry.name === 'build' ||
      entry.name === 'node_modules' ||
      entry.name === '.build'
    ) {
      continue
    }

    const absolutePath = path.join(currentDir, entry.name)
    const relativePath = path.relative(pluginDir, absolutePath).replace(/\\/g, '/')
    if (shouldSkipPackageEntry(relativePath, manifest, args)) {
      continue
    }

    if (entry.isDirectory()) {
      collectFiles(pluginDir, absolutePath, files, manifest, args)
      continue
    }

    const stat = fs.statSync(absolutePath)
    files[relativePath] = {
      content: new Uint8Array(fs.readFileSync(absolutePath)),
      mode: stat.mode
    }
  }
  return files
}

function artifactBaseName(manifest) {
  return manifest.id.startsWith('com.deepchat.plugins.')
    ? `deepchat-plugin-${manifest.id.slice('com.deepchat.plugins.'.length)}`
    : manifest.id
}

function artifactFileName(manifest, targetPlatform, targetArch) {
  const safeId = artifactBaseName(manifest).replace(/[^a-zA-Z0-9._-]/g, '-')
  const targetSuffix = targetPlatform && targetArch ? `-${targetPlatform}-${targetArch}` : ''
  return `${safeId}-${manifest.version}${targetSuffix}.dcplugin`
}

function targetKey(targetPlatform, targetArch) {
  return `${targetPlatform}/${targetArch}`
}

function releaseTag(version) {
  return version.startsWith('v') ? version : `v${version}`
}

function createPackageManifest(manifest, args) {
  const version = args.version || (args.releaseVersionFromRoot ? readRootPackageVersion() : manifest.version)
  const next = JSON.parse(
    JSON.stringify({ ...manifest, version })
      .replaceAll('${app.version}', version)
      .replaceAll('${arch}', args.targetArch)
      .replaceAll('${target.platform}', args.targetPlatform ?? '')
      .replaceAll(
        '${github.release.download}',
        `https://github.com/ThinkInAIXYZ/deepchat/releases/download/${releaseTag(version)}`
      )
  )
  if (
    Array.isArray(next.engines?.targets) &&
    isManifestTargetSupported(next, args.targetPlatform, args.targetArch)
  ) {
    next.engines.targets = [targetKey(args.targetPlatform, args.targetArch)]
  }
  if (next.source?.type === OFFICIAL_PLUGIN_SOURCE) {
    const assetName = artifactFileName(next, args.targetPlatform, args.targetArch)
    next.source.url = `https://github.com/ThinkInAIXYZ/deepchat/releases/download/${releaseTag(version)}/${assetName}`
  }
  return next
}

function scopeCuaToolPolicyToTarget(pluginDir, manifest, args) {
  if (manifest.id !== CUA_PLUGIN_ID) {
    return
  }

  const policies = (manifest.toolPolicies ?? []).filter(
    (policy) => policy.serverId === 'cua-driver'
  )
  if (
    policies.length !== 1 ||
    !policies[0].tools ||
    typeof policies[0].tools !== 'object' ||
    Array.isArray(policies[0].tools)
  ) {
    throw new Error('CUA must declare exactly one cua-driver tool policy')
  }
  const policy = policies[0]
  for (const [toolName, decision] of Object.entries(policy.tools)) {
    if (!['allow', 'ask', 'deny'].includes(decision)) {
      throw new Error(`Computer Use tool policy ${toolName} has invalid decision: ${decision}`)
    }
  }

  const cuaServer = (manifest.mcpServers ?? []).find((server) => server.id === 'cua-driver')
  if (!cuaServer?.toolCatalog) {
    throw new Error('CUA plugin must declare a target-specific tool catalog')
  }
  const catalogFile = assertFile(
    pluginDir,
    cuaServer.toolCatalog,
    `Computer Use MCP tool catalog ${targetKey(args.targetPlatform, args.targetArch)}`
  )
  const catalog = readComputerUseToolCatalog(catalogFile)
  const catalogNames = catalog.tools.map((tool) => tool.name)
  const catalogNameSet = new Set(catalogNames)
  const policyNames = Object.keys(policy.tools)
  const policyNameSet = new Set(policyNames)
  const missing = catalogNames.filter((name) => !policyNameSet.has(name))
  const invalidPlatformTools = catalogNames.filter((name) => {
    const platforms = Object.hasOwn(CUA_PLATFORM_SPECIFIC_TOOL_PLATFORMS, name)
      ? CUA_PLATFORM_SPECIFIC_TOOL_PLATFORMS[name]
      : undefined
    return platforms && !platforms.includes(args.targetPlatform)
  })
  const invalidExtra = policyNames.filter((name) => {
    if (catalogNameSet.has(name)) {
      return false
    }
    const platforms = Object.hasOwn(CUA_PLATFORM_SPECIFIC_TOOL_PLATFORMS, name)
      ? CUA_PLATFORM_SPECIFIC_TOOL_PLATFORMS[name]
      : undefined
    return !platforms || platforms.includes(args.targetPlatform)
  })
  if (missing.length > 0 || invalidPlatformTools.length > 0 || invalidExtra.length > 0) {
    const extra = [...new Set([...invalidPlatformTools, ...invalidExtra])].sort()
    throw new Error(
      `Computer Use tool policy/catalog mismatch (missing: ${missing.sort().join(', ') || 'none'}; extra: ${extra.join(', ') || 'none'})`
    )
  }

  policy.tools = Object.fromEntries(
    catalogNames.map((toolName) => [toolName, policy.tools[toolName]])
  )
}

export function isManifestTargetSupported(manifest, targetPlatform, targetArch) {
  const normalizedPlatform = String(targetPlatform).toLowerCase()
  const normalizedArch = String(targetArch).toLowerCase()
  if (manifest.id === FREEFALL_PLUGIN_ID && normalizedPlatform !== 'darwin') return false
  if (manifest.id === CUA_PLUGIN_ID && !['win32', 'linux'].includes(normalizedPlatform)) return false
  const aliases =
    normalizedPlatform === 'darwin' ? ['darwin', 'macos', 'mac'] : [normalizedPlatform]
  const targets = manifest.engines?.targets ?? []
  if (targets.length > 0) {
    const supportedTargets = targets.map((target) => String(target).toLowerCase())
    return aliases.some((platform) => supportedTargets.includes(`${platform}/${normalizedArch}`))
  }

  const platforms = new Set(
    (manifest.engines?.platforms ?? []).map((platform) => String(platform).toLowerCase())
  )
  return aliases.some((platform) => platforms.has(platform))
}

// A fresh checkout can have missing runtime directories. Existing directories must be real,
// just as they must be for the host to load the tool catalog and launch the helper.
export function assertUnlinkedRuntimeDirectories(pluginDir, ...targetSegments) {
  let directory = pluginDir
  for (const segment of ['', 'runtime', ...targetSegments]) {
    directory = path.join(directory, segment)
    const stat = fs.lstatSync(directory, { throwIfNoEntry: false })
    if (!stat) return
    if (!stat.isDirectory()) {
      throw new Error(`Computer Use runtime requires a real directory: ${directory}`)
    }
  }
}

function validateComputerUseRuntime(pluginDir, manifest, args) {
  if (!isComputerUsePlugin(manifest.id)) {
    return
  }
  const targetPlatform = args.targetPlatform ?? process.platform
  const key = targetKey(targetPlatform, args.targetArch)
  const freefall = manifest.id === FREEFALL_PLUGIN_ID
  const serverId = freefall ? 'freefall' : 'cua-driver'
  assertUnlinkedRuntimeDirectories(pluginDir, targetPlatform, args.targetArch)
  scopeCuaToolPolicyToTarget(pluginDir, manifest, args)
  assertFile(
    pluginDir,
    `runtime/${key}/${runtimeBinaryPath(targetPlatform)}`,
    `Computer Use runtime binary ${key}`
  )
  if (
    targetPlatform === 'win32' &&
    fileExists(pluginDir, `runtime/win32/${args.targetArch}/cua-driver-uia.exe`)
  ) {
    throw new Error(`CUA Windows runtime ${key} must not bundle cua-driver-uia.exe`)
  }
  if (freefall) validateFreefallRuntimeBundle(pluginDir, args.targetArch)
  const expectedDetect = freefall
    ? [
        `app-helper:${FREEFALL_HELPER_BINARY}`,
        `plugin:runtime/darwin/${args.targetArch}/${FREEFALL_HELPER_BINARY}`
      ]
    : [
        `plugin:runtime/win32/${args.targetArch}/cua-driver.exe`,
        `plugin:runtime/linux/${args.targetArch}/cua-driver`
      ]
  if (!isDeepStrictEqual(manifest.runtime?.detect, expectedDetect)) {
    throw new Error(`${manifest.id} runtime detect paths must match ${expectedDetect.join(', ')}`)
  }
  const [server] = manifest.mcpServers ?? []
  if (
    manifest.runtime?.id !== serverId ||
    manifest.mcpServers?.length !== 1 ||
    server.id !== serverId ||
    server.command !== '${runtime.' + serverId + '.command}' ||
    server.transport !== 'stdio'
  ) {
    throw new Error(`${manifest.id} must declare the ${serverId} stdio server and runtime`)
  }
  const adapter = freefall ? 'freefall-stdio-v1' : 'cua-embedded-v1'
  if (manifest.runtime.adapter !== adapter) {
    throw new Error(`${manifest.id} runtime must use the ${adapter} adapter`)
  }
  const expectedIntegrityDescriptor = `runtime/${targetPlatform}/${args.targetArch}/${INTEGRITY_DESCRIPTOR_NAME}`
  if (manifest.runtime.integrityDescriptor !== expectedIntegrityDescriptor) {
    throw new Error(`Computer Use runtime integrityDescriptor must be ${expectedIntegrityDescriptor}`)
  }
  const contract = freefall
    ? {
        ...CUA_EMBEDDED_ADAPTER_CONTRACT,
        driverVersion: '1.0.0',
        contractVersion: 'deepchat-stdio-v1'
      }
    : CUA_EMBEDDED_ADAPTER_CONTRACT
  if (!flatRecordEquals(manifest.runtime.adapterContract, contract)) {
    throw new Error(
      `Computer Use runtime adapter contract must be ${JSON.stringify(contract)}`
    )
  }
  const expectedArgs = ['mcp', '--embedded']
  if (JSON.stringify(server.args ?? []) !== JSON.stringify(expectedArgs)) {
    throw new Error(`Computer Use MCP server args must be ${JSON.stringify(expectedArgs)}`)
  }
  if (
    server.startMode !== 'onDemand' ||
    JSON.stringify(server.surfaces) !== JSON.stringify(['tools']) ||
    server.inheritEnv !== 'minimal'
  ) {
    throw new Error(
      'Computer Use MCP server must be on-demand, tools-only, and use minimal environment inheritance'
    )
  }
  const expectedCatalogPath = `runtime/${targetPlatform}/${args.targetArch}/tool-catalog.json`
  if (server.toolCatalog !== expectedCatalogPath) {
    throw new Error(`Computer Use MCP server toolCatalog must be ${expectedCatalogPath}`)
  }
  const env = server.env ?? {}
  if (!flatRecordEquals(env, {})) {
    throw new Error('Computer Use MCP server must not declare environment overrides')
  }

  const catalogFile = assertFile(pluginDir, expectedCatalogPath, `Computer Use MCP tool catalog ${key}`)
  const catalog = readComputerUseToolCatalog(catalogFile)
  if (catalog.version !== contract.driverVersion) {
    throw new Error(
      `Computer Use MCP tool catalog version must be ${contract.driverVersion}`
    )
  }
  validateToolPolicies(manifest, catalog)
}

function validateToolPolicies(manifest, catalog) {
  const policies = manifest.toolPolicies ?? []
  if (
    policies.length !== 1 ||
    policies[0].serverId !== manifest.runtime.id ||
    !policies[0].tools ||
    typeof policies[0].tools !== 'object' ||
    Array.isArray(policies[0].tools)
  ) {
    throw new Error(`${manifest.id} must declare exactly one ${manifest.runtime.id} tool policy`)
  }
  const catalogNames = catalog.tools.map((tool) => tool.name).sort()
  const policyNames = Object.keys(policies[0].tools).sort()
  if (JSON.stringify(policyNames) !== JSON.stringify(catalogNames)) {
    const missing = catalogNames.filter((name) => !policyNames.includes(name))
    const extra = policyNames.filter((name) => !catalogNames.includes(name))
    throw new Error(
      `Computer Use tool policy/catalog mismatch (missing: ${missing.join(', ') || 'none'}; extra: ${extra.join(', ') || 'none'})`
    )
  }
  for (const [toolName, decision] of Object.entries(policies[0].tools)) {
    if (!['allow', 'ask', 'deny'].includes(decision)) {
      throw new Error(`Computer Use tool policy ${toolName} has invalid decision: ${decision}`)
    }
  }
}

function validateFreefallRuntimeBundle(pluginDir, targetArch) {
  const helperRoot = `runtime/darwin/${targetArch}/${FREEFALL_DARWIN_HELPER_APP_NAME}`
  const legacyExecutablePath = `runtime/darwin/${targetArch}/CuaDriver.app/Contents/MacOS/cua-driver`
  const legacyCodeResourcesPath = `${helperRoot}/Contents/CodeResources`
  if (fileExists(pluginDir, legacyExecutablePath)) {
    throw new Error(`Freefall macOS runtime must not stage legacy helper path ${legacyExecutablePath}`)
  }
  if (fileExists(pluginDir, legacyCodeResourcesPath)) {
    throw new Error(`Freefall macOS runtime must not stage legacy signature file ${legacyCodeResourcesPath}`)
  }

  const infoPlistPath = `${helperRoot}/Contents/Info.plist`
  const infoPlistFile = assertFile(pluginDir, infoPlistPath, `Freefall macOS helper Info.plist ${targetArch}`)
  const infoPlist = fs.readFileSync(infoPlistFile, 'utf8')
  const bundleIdentifier = readPlistString(infoPlist, 'CFBundleIdentifier')
  if (bundleIdentifier !== FREEFALL_DARWIN_HELPER_BUNDLE_IDENTIFIER) {
    throw new Error(
      `Freefall macOS helper CFBundleIdentifier must be ${FREEFALL_DARWIN_HELPER_BUNDLE_IDENTIFIER}`
    )
  }
  const executable = readPlistString(infoPlist, 'CFBundleExecutable')
  if (executable !== FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME) {
    throw new Error(`Freefall macOS helper CFBundleExecutable must be ${FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME}`)
  }
}

function buildChecksums(files) {
  return Object.fromEntries(
    Object.entries(files)
      .sort(([left], [right]) => left.localeCompare(right))
      .map(([filePath, content]) => [
        filePath,
        createHash('sha256').update(Buffer.from(content.content)).digest('hex')
      ])
  )
}

function createZipInput(files) {
  return Object.fromEntries(
    Object.entries(files).map(([filePath, file]) => {
      const mode = file.mode & 0o777
      if ((mode & 0o111) !== 0) {
        return [filePath, [file.content, { os: 3, attrs: mode << 16 }]]
      }
      return [filePath, file.content]
    })
  )
}

function createDarwinSigningContract(purpose) {
  const distribution = purpose === 'distribution'
  const teamId = distribution ? String(process.env.DEEPCHAT_APPLE_NOTARY_TEAM_ID ?? '') : null
  if (distribution && !/^[A-Z0-9]{10}$/.test(teamId)) {
    throw new Error('Freefall macOS distribution integrity descriptor requires a valid Apple Team ID')
  }
  return {
    bundlePath: FREEFALL_DARWIN_HELPER_APP_NAME,
    bundleIdentifier: FREEFALL_DARWIN_HELPER_BUNDLE_IDENTIFIER,
    signatureType: distribution ? 'developer-id' : 'ad-hoc',
    teamId,
    hardenedRuntime: true,
    entitlements: { ...FREEFALL_DARWIN_ALLOWED_ENTITLEMENTS }
  }
}

function isPackagedExecutable(relativePath, file, targetPlatform) {
  if (targetPlatform === 'win32') {
    return ['.bat', '.cmd', '.com', '.exe', '.ps1'].includes(
      path.posix.extname(relativePath).toLowerCase()
    )
  }
  if (process.platform === 'win32') {
    return (
      (file.mode & 0o111) !== 0 ||
      relativePath === runtimeBinaryPath(targetPlatform) ||
      ['.bat', '.cmd', '.com', '.exe', '.ps1', '.sh'].includes(
        path.posix.extname(relativePath).toLowerCase()
      )
    )
  }
  return (file.mode & 0o111) !== 0
}

function runtimeBinaryPath(platform) {
  if (platform === 'darwin') return FREEFALL_HELPER_BINARY
  if (platform === 'win32') return 'cua-driver.exe'
  if (platform === 'linux') return 'cua-driver'
  throw new Error(`Unsupported Computer Use runtime platform: ${platform}`)
}

export function createComputerUseRuntimeIntegrityDescriptor(files, manifest, args) {
  if (
    !isComputerUsePlugin(manifest.id) ||
    !isManifestTargetSupported(manifest, args.targetPlatform, args.targetArch)
  ) {
    throw new Error(
      `Cannot create Computer Use integrity descriptor for ${manifest.id} on ${args.targetPlatform}/${args.targetArch}`
    )
  }
  const runtimeRoot = `runtime/${args.targetPlatform}/${args.targetArch}`
  const runtimePrefix = `${runtimeRoot}/`
  const targetFiles = Object.entries(files)
    .filter(
      ([filePath]) =>
        filePath.startsWith(runtimePrefix) &&
        filePath !== `${runtimeRoot}/${INTEGRITY_DESCRIPTOR_NAME}`
    )
    .map(([filePath, file]) => [filePath.slice(runtimePrefix.length), file])
    .sort(([left], [right]) => left.localeCompare(right))
  if (targetFiles.length === 0) {
    throw new Error(`Computer Use runtime integrity cannot describe an empty target: ${runtimeRoot}`)
  }

  const binaryPath = runtimeBinaryPath(args.targetPlatform)
  const catalogPath = 'tool-catalog.json'
  const fileHashes = Object.fromEntries(
    targetFiles.map(([filePath, file]) => [
      filePath,
      createHash('sha256').update(Buffer.from(file.content)).digest('hex')
    ])
  )
  for (const requiredPath of [binaryPath, catalogPath]) {
    if (!fileHashes[requiredPath]) {
      throw new Error(`Computer Use runtime integrity is missing required artifact: ${requiredPath}`)
    }
  }
  const executablePaths = targetFiles
    .filter(([filePath, file]) => isPackagedExecutable(filePath, file, args.targetPlatform))
    .map(([filePath]) => filePath)
  if (executablePaths.length !== 1 || executablePaths[0] !== binaryPath) {
    throw new Error(
      `Computer Use runtime integrity requires exactly one executable (${binaryPath}), received ${executablePaths.join(', ') || 'none'}`
    )
  }

  return {
    schemaVersion: 1,
    pluginId: manifest.id,
    runtimeId: manifest.runtime.id,
    runtimeVersion: manifest.runtime.adapterContract.driverVersion,
    target: `${args.targetPlatform}/${args.targetArch}`,
    runtimeRoot,
    binaryPath,
    catalogPath,
    files: fileHashes,
    executablePaths,
    ...(args.targetPlatform === 'darwin'
      ? {
          macos: createDarwinSigningContract(args.purpose)
        }
      : {})
  }
}

export function writeComputerUseRuntimeIntegrityDescriptor(pluginDir, args) {
  assertUnlinkedRuntimeDirectories(pluginDir, args.targetPlatform, args.targetArch)
  const sourceManifest = readManifest(pluginDir)
  const manifest = createPackageManifest(sourceManifest, {
    version: sourceManifest.version,
    releaseVersionFromRoot: false,
    targetPlatform: args.targetPlatform,
    targetArch: args.targetArch
  })
  const files = collectFiles(pluginDir, pluginDir, {}, manifest, args)
  const descriptor = createComputerUseRuntimeIntegrityDescriptor(files, manifest, args)
  const descriptorRelativePath = assertSafeRelativePath(
    manifest.runtime.integrityDescriptor,
    'Computer Use runtime integrity descriptor'
  )
  const descriptorPath = path.join(pluginDir, ...descriptorRelativePath.split('/'))
  const temporaryPath = path.join(
    path.dirname(descriptorPath),
    `.${path.basename(descriptorPath)}-${randomUUID()}.tmp`
  )
  const backupPath = `${temporaryPath}.backup`
  fs.mkdirSync(path.dirname(descriptorPath), { recursive: true })
  try {
    fs.writeFileSync(temporaryPath, `${JSON.stringify(descriptor, null, 2)}\n`, { flag: 'wx' })
    try {
      fs.renameSync(temporaryPath, descriptorPath)
    } catch (error) {
      if (
        !(error instanceof Error) ||
        !['EEXIST', 'EPERM'].includes(error.code)
      ) {
        throw error
      }
      fs.renameSync(descriptorPath, backupPath)
      try {
        fs.renameSync(temporaryPath, descriptorPath)
      } catch (replacementError) {
        try {
          fs.renameSync(backupPath, descriptorPath)
        } catch (restoreError) {
          throw new AggregateError(
            [replacementError, restoreError],
            'Computer Use runtime integrity descriptor replacement and rollback failed'
          )
        }
        throw replacementError
      }
      fs.rmSync(backupPath, { force: true })
    }
  } finally {
    fs.rmSync(temporaryPath, { force: true })
  }
  return { descriptor, descriptorPath }
}

function packagePlugin(pluginDir, outDir, manifest, args) {
  const files = collectFiles(pluginDir, pluginDir, {}, manifest, args)
  files['plugin.json'] = {
    content: new TextEncoder().encode(`${JSON.stringify(manifest, null, 2)}\n`),
    mode: 0o644
  }
  if (isComputerUsePlugin(manifest.id)) {
    const [server] = manifest.mcpServers
    files[`mcp/${server.id}.json`] = {
      content: new TextEncoder().encode(`${JSON.stringify(server, null, 2)}\n`),
      mode: 0o644
    }
    const [policy] = manifest.toolPolicies
    files['policies/tool-policy.json'] = {
      content: new TextEncoder().encode(`${JSON.stringify(policy, null, 2)}\n`),
      mode: files['policies/tool-policy.json']?.mode ?? 0o644
    }
    const descriptor = createComputerUseRuntimeIntegrityDescriptor(files, manifest, {
      ...args,
      pluginDir
    })
    files[manifest.runtime.integrityDescriptor] = {
      content: new TextEncoder().encode(`${JSON.stringify(descriptor, null, 2)}\n`),
      mode: 0o644
    }
  }
  files['checksums.json'] = {
    content: new TextEncoder().encode(`${JSON.stringify(buildChecksums(files), null, 2)}\n`),
    mode: 0o644
  }

  fs.mkdirSync(outDir, { recursive: true })
  const outPath = path.join(outDir, artifactFileName(manifest, args.targetPlatform, args.targetArch))
  fs.writeFileSync(outPath, Buffer.from(zipSync(createZipInput(files), { level: 6 })))
  return outPath
}

function collectRuntimeFiles(pluginDir, currentDir, files = {}) {
  for (const entry of fs.readdirSync(currentDir, { withFileTypes: true })) {
    const absolutePath = path.join(currentDir, entry.name)
    const relativePath = path.relative(pluginDir, absolutePath).split(path.sep).join('/')
    if (entry.isSymbolicLink()) {
      throw new Error(`Symlink is not allowed in Computer Use runtime: ${relativePath}`)
    }
    if (entry.isDirectory()) {
      collectRuntimeFiles(pluginDir, absolutePath, files)
      continue
    }
    if (!entry.isFile()) {
      throw new Error(`Unsupported file type in Computer Use runtime: ${relativePath}`)
    }
    const stat = fs.lstatSync(absolutePath)
    files[relativePath] = {
      content: new Uint8Array(fs.readFileSync(absolutePath)),
      mode: stat.mode
    }
  }
  return files
}

export function verifyComputerUseRuntimeIntegrity(pluginDir, args) {
  const targetPlatform = args.targetPlatform ?? process.platform
  const targetArch = args.targetArch ?? process.arch
  const purpose = args.purpose
  const sourceManifest = readManifest(pluginDir)
  const manifest = createPackageManifest(sourceManifest, {
    version: sourceManifest.version,
    releaseVersionFromRoot: false,
    targetPlatform,
    targetArch
  })
  const runtimeArgs = {
    ...args,
    pluginDir,
    targetPlatform,
    targetArch,
    purpose
  }
  validateManifest(pluginDir, manifest)
  if (!isManifestTargetSupported(manifest, targetPlatform, targetArch)) {
    throw new Error(
      `Plugin ${manifest.id} does not support ${targetKey(targetPlatform, targetArch)}`
    )
  }
  validateComputerUseRuntime(pluginDir, manifest, runtimeArgs)

  const runtimeRoot = path.join(pluginDir, 'runtime', targetPlatform, targetArch)
  const files = collectRuntimeFiles(pluginDir, runtimeRoot)

  const descriptorRelativePath = assertSafeRelativePath(
    manifest.runtime.integrityDescriptor,
    'Computer Use runtime integrity descriptor'
  )
  const descriptorPath = assertFile(
    pluginDir,
    descriptorRelativePath,
    'Computer Use runtime integrity descriptor'
  )
  const actual = JSON.parse(fs.readFileSync(descriptorPath, 'utf8'))
  const expected = createComputerUseRuntimeIntegrityDescriptor(files, manifest, runtimeArgs)
  if (!isDeepStrictEqual(actual, expected)) {
    throw new Error(`Computer Use runtime integrity descriptor mismatch: ${descriptorRelativePath}`)
  }
  return expected
}

function main() {
  try {
    const args = parseArgs(process.argv.slice(2))
    const sourceManifest = readManifest(args.pluginDir)
    const manifest = createPackageManifest(sourceManifest, args)
    validateManifest(args.pluginDir, manifest)
    if (!isManifestTargetSupported(manifest, args.targetPlatform, args.targetArch)) {
      throw new Error(
        `Plugin ${manifest.id} does not support ${targetKey(args.targetPlatform, args.targetArch)}`
      )
    }
    validateComputerUseRuntime(args.pluginDir, manifest, args)
    if (args.validateOnly) {
      console.log(`Plugin ${manifest.id}@${manifest.version} is valid`)
    } else {
      const outPath = packagePlugin(args.pluginDir, args.outDir, manifest, args)
      console.log(`Packaged ${manifest.id}@${manifest.version}: ${outPath}`)
    }
  } catch (error) {
    fail(error instanceof Error ? error.message : String(error))
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main()
}

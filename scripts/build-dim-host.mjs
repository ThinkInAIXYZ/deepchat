import { spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { copyFile, cp, mkdir, readFile, rename, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { nativeSource } from './prepare-dim-source.mjs'
import { assertDimBinary, dimRustTarget } from './dim-native-contract.mjs'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const source = path.join(root, 'native/dim-host')
const lock = JSON.parse(await readFile(path.join(root, 'resources/dim-runtime-lock.json'), 'utf8'))
const nativeLock = JSON.parse(
  await readFile(path.join(root, 'resources/dim-native-host-lock.json'), 'utf8')
)
if (
  lock.pluginApiVersion !== nativeLock.apiVersion ||
  nativeSource.sourceRevision !== nativeLock.sourceRevision ||
  nativeSource.storeFormat !== nativeLock.storeFormat ||
  nativeSource.assemblyPatch.sha256 !== nativeLock.assemblyPatch.sha256 ||
  JSON.stringify(nativeSource.sourcePatches) !== JSON.stringify(nativeLock.sourcePatches) ||
  JSON.stringify(nativeSource.extensionPatches) !== JSON.stringify(nativeLock.extensionPatches)
)
  throw new Error('Native assembly lock mismatch')
const target = `${process.platform}-${process.arch}`
if (!lock.artifacts[target]) throw new Error(`Unsupported native dim host target: ${target}`)
const profile = process.argv.includes('--dev') ? 'dev' : 'release'
const expectedRustTarget = dimRustTarget(process.platform, process.arch)
const rustTarget = process.env.CARGO_BUILD_TARGET
const cargoTargetDirectory = process.env.CARGO_TARGET_DIR
  ? path.resolve(source, process.env.CARGO_TARGET_DIR)
  : path.join(source, 'target')
if (rustTarget && rustTarget !== expectedRustTarget)
  throw new Error(`CARGO_BUILD_TARGET must match ${target}: ${expectedRustTarget}`)
const cargoLock = await readFile(path.join(source, 'Cargo.lock'))
if (createHash('sha256').update(cargoLock).digest('hex') !== nativeLock.cargoLockSha256)
  throw new Error('Native Cargo.lock digest mismatch')
const cargo = process.env.CARGO ?? 'cargo'
await new Promise((resolve, reject) => {
  const child = spawn(
    cargo,
    [
      'build',
      '--manifest-path',
      path.join(source, 'Cargo.toml'),
      '--locked',
      ...(rustTarget ? ['--target', rustTarget] : []),
      ...(profile === 'release' ? ['--release'] : [])
    ],
    { stdio: 'inherit', cwd: source }
  )
  child.once('error', reject)
  child.once('exit', (code) => (code === 0 ? resolve() : reject(new Error(`cargo exited ${code}`))))
})
const name = process.platform === 'win32' ? 'deepchat-dim-host.exe' : 'deepchat-dim-host'
const destination = path.join(root, 'runtime/dim/native', target)
await mkdir(destination, { recursive: true })
const binary = await readFile(
  path.join(
    cargoTargetDirectory,
    ...(rustTarget ? [rustTarget] : []),
    profile === 'dev' ? 'debug' : 'release',
    name
  )
)
assertDimBinary(binary, process.platform, process.arch)
await copyFile(
  path.join(
    cargoTargetDirectory,
    ...(rustTarget ? [rustTarget] : []),
    profile === 'dev' ? 'debug' : 'release',
    name
  ),
  path.join(destination, `${name}.tmp`)
)
await rename(path.join(destination, `${name}.tmp`), path.join(destination, name))
const officialRelease = path.join(root, 'runtime/dim/releases', `${lock.version}-${target}`)
await cp(path.join(officialRelease, 'licenses'), path.join(destination, 'licenses'), {
  recursive: true
})
for (const name of ['LICENSE', 'NOTICE'])
  await copyFile(path.join(officialRelease, name), path.join(destination, name))
await writeFile(
  path.join(destination, 'DEEPCHAT-NATIVE-NOTICE.txt'),
  `DeepChat native dim assembly\nBase: ${lock.sourceCommit}\n` +
    'Modified Provider assembly to enable ProviderSecretHost and referenced custom headers.\n' +
    'Resolves explicitly referenced product admission for anonymous connections.\n' +
    'Adds an explicit Session host-value replacement to the builder assembly API.\n' +
    'Re-exports AgentIndex and typed Agent/session ownership owners; exposes ProviderService activity.\n' +
    'Adds cold-import admission to the native Session file ownership writer.\n' +
    'Exposes native MCP resource initialization and per-Session title model preference.\n' +
    'Reports rejected desktop MCP authorization leases without retrying requests.\n' +
    'Adds per-connection fetch injection to the native Jev configuration.\n' +
    'Adds an optional native provider connection preparation and recovery host.\n' +
    'Preserves cmd.exe command-string quoting in native process spawning.\n' +
    'Adds opt-in WSL bash execution with workspace translation and shell path guidance.\n' +
    'Validates custom Git Bash paths and keeps the approved shell for each exec call.\n' +
    'Adds validated historical message groups to native context projection; no historical tools run.\n' +
    'Adds graceful product host shutdown when the desktop stdin pipe closes.\n' +
    'Preserves validated Azure deployment URLs and explicit Anthropic Messages endpoints.\n' +
    'Allows explicit wait timeouts up to one hour.\n' +
    'Allows cancelling applied-but-unconsumed native inputs by input identity.\n' +
    'Runs Code Mode evaluation on a bounded blocking worker so the host can deliver cancellation.\n' +
    'Backports Dim #3350 (0396c0096e) for provider context overflow recovery. MIT, Copyright (c) 2026 arcships.\n' +
    'Backports Dim #3363 (64d151566c) for summary overflow recovery. MIT, Copyright (c) 2026 arcships.\n' +
    'Retries a stream cut in place only before this request committed any output.\n' +
    'Backports Dim #3353 for prepared context estimates and branch usage recovery.\n' +
    'DeepChat adds configuration, auxiliary-model, context and credential-reference plugins.\n' +
    'Execution implementations are supplied by dim. DeepChat additions: Apache-2.0.\n'
)
await writeFile(
  path.join(destination, 'manifest.json'),
  JSON.stringify(
    {
      schemaVersion: 1,
      target,
      rustTarget: expectedRustTarget,
      profile,
      executable: name,
      sourceRevision: nativeLock.sourceRevision,
      baseRelease: lock.version,
      serverVersion: nativeLock.serverVersion,
      bridgeVersion: nativeLock.bridgeVersion,
      storeFormat: nativeSource.storeFormat,
      apiVersion: nativeLock.apiVersion,
      sha256: createHash('sha256').update(binary).digest('hex'),
      cargoLockSha256: createHash('sha256').update(cargoLock).digest('hex'),
      assemblyPatch: nativeSource.assemblyPatch,
      sourcePatches: nativeSource.sourcePatches,
      extensionPatches: nativeSource.extensionPatches
    },
    null,
    2
  ) + '\n'
)
console.log(`Built native dim plugin host: ${destination}`)

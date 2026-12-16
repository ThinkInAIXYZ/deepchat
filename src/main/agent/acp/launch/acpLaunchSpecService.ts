import fs from 'fs'
import os from 'os'
import path from 'path'
import { execFileSync } from 'child_process'
import { createHash } from 'crypto'
import { strFromU8, unzipSync } from 'fflate'
import type { AcpAgentConfig } from '@shared/types/acp'
import type {
  AcpAgentInstallState,
  AcpManualAgent,
  AcpRegistryAgent,
  AcpRegistryBinaryDistribution,
  AcpResolvedLaunchSpec
} from '@shared/types/acp'

type RegistryDistributionSelection =
  | {
      type: 'binary'
      targetKey: string
      binary: AcpRegistryBinaryDistribution
    }
  | {
      type: 'npx' | 'uvx'
      runner: {
        package: string
        args?: string[]
        env?: Record<string, string>
      }
    }

type DownloadedArchive = {
  archivePath: string
  tempDir: string
}

const SAFE_INSTALL_SEGMENT_PATTERN = /^[A-Za-z0-9._-]+$/
const SHA256_PATTERN = /^[a-f0-9]{64}$/i
const ACP_BINARY_DOWNLOAD_TIMEOUT_MS = 2 * 60_000
const TAR_ARCHIVE_EXTENSIONS = [
  '.tar.gz',
  '.tgz',
  '.tar.xz',
  '.txz',
  '.tar.bz2',
  '.tbz2',
  '.tar.zst',
  '.tar'
]

const sanitizeRelativePath = (input: string): string => {
  const trimmed = input.replace(/^\.\/+/, '').trim()
  const normalized = path.posix.normalize(trimmed.replace(/\\/g, '/'))
  if (!normalized || normalized.startsWith('..') || path.posix.isAbsolute(normalized)) {
    throw new Error(`Unsafe archive path: ${input}`)
  }
  return normalized
}

const sanitizeInstallSegment = (value: string, label: string): string => {
  const trimmed = value.trim()
  if (!trimmed || !SAFE_INSTALL_SEGMENT_PATTERN.test(trimmed)) {
    throw new Error(`Unsafe ACP registry ${label}: ${value}`)
  }
  return trimmed
}

const ensureDir = (dir: string): void => {
  if (!fs.existsSync(dir)) {
    fs.mkdirSync(dir, { recursive: true })
  }
}

const isPathWithinRoot = (candidatePath: string, rootPath: string, allowEqual = false): boolean => {
  const relative = path.relative(rootPath, candidatePath)
  if (!relative) {
    return allowEqual
  }

  return !relative.startsWith('..') && !path.isAbsolute(relative)
}

const listFilesRecursive = (root: string): string[] => {
  if (!fs.existsSync(root)) {
    return []
  }

  const entries = fs.readdirSync(root, { withFileTypes: true })
  const files: string[] = []
  for (const entry of entries) {
    const fullPath = path.join(root, entry.name)
    if (entry.isDirectory()) {
      files.push(...listFilesRecursive(fullPath))
      continue
    }
    files.push(fullPath)
  }
  return files
}

const readZipFileModes = (archive: Buffer): Map<string, number> => {
  const modes = new Map<string, number>()
  const firstEndOffset = Math.max(0, archive.length - 22 - 0xffff)
  let endOffset = archive.length - 22
  while (
    endOffset >= firstEndOffset &&
    (archive.readUInt32LE(endOffset) !== 0x06054b50 ||
      endOffset + 22 + archive.readUInt16LE(endOffset + 20) > archive.length)
  ) {
    endOffset--
  }
  if (endOffset < firstEndOffset) {
    throw new Error('Invalid ZIP central directory')
  }

  let count = archive.readUInt16LE(endOffset + 10)
  let offset = archive.readUInt32LE(endOffset + 16)
  if (endOffset >= 20 && archive.readUInt32LE(endOffset - 20) === 0x07064b50) {
    const zip64Offset = Number(archive.readBigUInt64LE(endOffset - 12))
    if (zip64Offset > archive.length - 56 || archive.readUInt32LE(zip64Offset) !== 0x06064b50) {
      throw new Error('Invalid ZIP central directory')
    }
    count = Number(archive.readBigUInt64LE(zip64Offset + 32))
    offset = Number(archive.readBigUInt64LE(zip64Offset + 48))
  }

  for (let index = 0; index < count; index++) {
    if (offset + 46 > archive.length || archive.readUInt32LE(offset) !== 0x02014b50) {
      throw new Error('Invalid ZIP central directory')
    }
    const nameLength = archive.readUInt16LE(offset + 28)
    const nameEnd = offset + 46 + nameLength
    const nextOffset =
      nameEnd + archive.readUInt16LE(offset + 30) + archive.readUInt16LE(offset + 32)
    if (nextOffset > archive.length) {
      throw new Error('Invalid ZIP central directory')
    }

    const host = archive[offset + 5]
    const mode = archive.readUInt32LE(offset + 38) >>> 16
    const kind = mode & 0o170000
    const permissions = mode & 0o777
    if ((host === 3 || host === 19) && permissions !== 0 && (kind === 0 || kind === 0o100000)) {
      const flags = archive.readUInt16LE(offset + 8)
      const name = strFromU8(archive.subarray(offset + 46, nameEnd), !(flags & 0x0800))
      modes.set(name, permissions)
    }
    offset = nextOffset
  }
  return modes
}

export class AcpLaunchSpecService {
  private readonly installRoot: string

  constructor(registryRoot: string) {
    this.installRoot = path.join(registryRoot, 'agents')
    ensureDir(this.installRoot)
  }

  buildRegistryPreview(agent: AcpRegistryAgent): Pick<AcpAgentConfig, 'command' | 'args'> {
    const selection = this.selectRegistryDistribution(agent)
    if (!selection) {
      return {
        command: 'unsupported',
        args: []
      }
    }

    if (selection.type === 'binary') {
      return {
        command: selection.binary.cmd,
        args: selection.binary.args ?? []
      }
    }

    return {
      command: selection.type,
      args:
        selection.type === 'npx'
          ? ['-y', selection.runner.package, ...(selection.runner.args ?? [])]
          : [selection.runner.package, ...(selection.runner.args ?? [])]
    }
  }

  selectRegistryDistribution(agent: AcpRegistryAgent): RegistryDistributionSelection | null {
    const platformKey = this.getPlatformKey()

    if (platformKey && agent.distribution.binary?.[platformKey]) {
      return {
        type: 'binary',
        targetKey: platformKey,
        binary: agent.distribution.binary[platformKey]
      }
    }

    if (agent.distribution.npx) {
      return {
        type: 'npx',
        runner: agent.distribution.npx
      }
    }

    if (agent.distribution.uvx) {
      return {
        type: 'uvx',
        runner: agent.distribution.uvx
      }
    }

    return null
  }

  async ensureRegistryAgentInstalled(
    agent: AcpRegistryAgent,
    currentState: AcpAgentInstallState | null,
    options?: { repair?: boolean }
  ): Promise<AcpAgentInstallState> {
    const selection = this.selectRegistryDistribution(agent)
    const lastCheckedAt = Date.now()

    if (!selection) {
      return {
        status: 'error',
        version: agent.version,
        distributionType: null,
        lastCheckedAt,
        error: `No compatible distribution found for ${process.platform}/${process.arch}`
      }
    }

    if (selection.type !== 'binary') {
      return {
        status: 'installed',
        distributionType: selection.type,
        version: agent.version,
        lastCheckedAt,
        installedAt: currentState?.installedAt ?? lastCheckedAt,
        installDir: null,
        error: null
      }
    }

    const binaryConfig = selection.binary
    const installDir = this.getBinaryInstallDir(agent)
    const commandPath = this.resolveInstalledBinaryPath(installDir, binaryConfig.cmd)

    if (!options?.repair && commandPath) {
      return {
        status: 'installed',
        distributionType: 'binary',
        version: agent.version,
        lastCheckedAt,
        installedAt: currentState?.installedAt ?? lastCheckedAt,
        installDir,
        error: null
      }
    }

    try {
      if (options?.repair && fs.existsSync(installDir)) {
        fs.rmSync(installDir, { recursive: true, force: true })
      }
      ensureDir(installDir)

      const downloadedArchive = await this.downloadArchive(
        binaryConfig.archive,
        agent,
        binaryConfig.sha256
      )
      try {
        await this.extractArchive(downloadedArchive.archivePath, installDir, binaryConfig.cmd)
      } finally {
        fs.rmSync(downloadedArchive.tempDir, { recursive: true, force: true })
      }

      const installedCommand = this.resolveInstalledBinaryPath(installDir, binaryConfig.cmd)
      if (!installedCommand) {
        throw new Error(`Installed archive does not contain ${binaryConfig.cmd}`)
      }

      if (process.platform !== 'win32') {
        try {
          fs.accessSync(installedCommand, fs.constants.X_OK)
        } catch {
          fs.chmodSync(installedCommand, 0o755)
        }
      }

      return {
        status: 'installed',
        distributionType: 'binary',
        version: agent.version,
        lastCheckedAt,
        installedAt: lastCheckedAt,
        installDir,
        error: null
      }
    } catch (error) {
      return {
        status: 'error',
        distributionType: 'binary',
        version: agent.version,
        lastCheckedAt,
        installedAt: currentState?.installedAt ?? null,
        installDir,
        error: error instanceof Error ? error.message : String(error)
      }
    }
  }

  async uninstallRegistryAgent(
    agent: AcpRegistryAgent,
    installState: AcpAgentInstallState | null
  ): Promise<void> {
    const selection = this.selectRegistryDistribution(agent)
    if (selection?.type !== 'binary') {
      return
    }

    const candidateDirs = new Set<string>()
    if (typeof installState?.installDir === 'string' && installState.installDir.trim()) {
      candidateDirs.add(path.resolve(installState.installDir))
    }
    candidateDirs.add(this.getBinaryInstallDir(agent))

    for (const installDir of candidateDirs) {
      this.removeInstallDir(installDir)
    }

    this.pruneEmptyAgentInstallRoot(agent.id)
  }

  async resolveRegistryLaunchSpec(
    agent: AcpRegistryAgent,
    installState: AcpAgentInstallState | null
  ): Promise<AcpResolvedLaunchSpec> {
    const selection = this.selectRegistryDistribution(agent)
    if (!selection) {
      throw new Error(
        `ACP registry agent ${agent.id} does not support ${process.platform}/${process.arch}`
      )
    }

    if (selection.type === 'binary') {
      const ensuredState = await this.ensureRegistryAgentInstalled(agent, installState)
      if (ensuredState.status !== 'installed' || !ensuredState.installDir) {
        throw new Error(ensuredState.error || `Failed to install ACP agent ${agent.id}`)
      }

      const installedCommand = this.resolveInstalledBinaryPath(
        ensuredState.installDir,
        selection.binary.cmd
      )
      if (!installedCommand) {
        throw new Error(`Installed binary for ${agent.id} is missing`)
      }

      return {
        agentId: agent.id,
        source: 'registry',
        distributionType: 'binary',
        version: agent.version,
        command: installedCommand,
        args: selection.binary.args ?? [],
        env: selection.binary.env ?? {},
        installDir: ensuredState.installDir
      }
    }

    return {
      agentId: agent.id,
      source: 'registry',
      distributionType: selection.type,
      version: agent.version,
      command: selection.type,
      args:
        selection.type === 'npx'
          ? ['-y', selection.runner.package, ...(selection.runner.args ?? [])]
          : [selection.runner.package, ...(selection.runner.args ?? [])],
      env: selection.runner.env ?? {},
      installDir: null
    }
  }

  resolveManualLaunchSpec(agent: AcpManualAgent): AcpResolvedLaunchSpec {
    return {
      agentId: agent.id,
      source: 'manual',
      distributionType: 'manual',
      command: agent.command,
      args: agent.args ?? [],
      env: agent.env ?? {},
      installDir: null
    }
  }

  private getBinaryInstallDir(agent: AcpRegistryAgent): string {
    const safeAgentId = sanitizeInstallSegment(agent.id, 'agent id')
    const safeVersion = sanitizeInstallSegment(agent.version, 'agent version')
    const installDir = path.join(this.installRoot, safeAgentId, safeVersion)
    const resolvedInstallDir = path.resolve(installDir)
    const resolvedInstallRoot = path.resolve(this.installRoot)

    if (!isPathWithinRoot(resolvedInstallDir, resolvedInstallRoot)) {
      throw new Error(`Unsafe ACP install directory for ${agent.id}@${agent.version}`)
    }

    return resolvedInstallDir
  }

  private resolveInstalledBinaryPath(installDir: string, cmd: string): string | null {
    const normalized = sanitizeRelativePath(cmd)
    const directPath = path.join(installDir, normalized)
    if (fs.existsSync(directPath)) {
      return directPath
    }

    const basename = path.basename(normalized)
    return listFilesRecursive(installDir).find((file) => path.basename(file) === basename) ?? null
  }

  private removeInstallDir(installDir: string): void {
    const resolvedInstallDir = path.resolve(installDir)
    const resolvedInstallRoot = path.resolve(this.installRoot)

    if (!isPathWithinRoot(resolvedInstallDir, resolvedInstallRoot)) {
      throw new Error(`Unsafe ACP install directory for uninstall: ${installDir}`)
    }

    if (!fs.existsSync(resolvedInstallDir)) {
      return
    }

    fs.rmSync(resolvedInstallDir, { recursive: true, force: true })
  }

  private pruneEmptyAgentInstallRoot(agentId: string): void {
    const safeAgentId = sanitizeInstallSegment(agentId, 'agent id')
    const agentRoot = path.resolve(path.join(this.installRoot, safeAgentId))
    const resolvedInstallRoot = path.resolve(this.installRoot)

    if (!isPathWithinRoot(agentRoot, resolvedInstallRoot) || !fs.existsSync(agentRoot)) {
      return
    }

    const remainingEntries = fs.readdirSync(agentRoot)
    if (remainingEntries.length === 0) {
      fs.rmSync(agentRoot, { recursive: true, force: true })
    }
  }

  private getPlatformKey(): string | null {
    const platformMap: Record<string, string> = {
      darwin: 'darwin',
      linux: 'linux',
      win32: 'windows'
    }
    const archMap: Record<string, string> = {
      arm64: 'aarch64',
      x64: 'x86_64'
    }

    const platform = platformMap[process.platform]
    const arch = archMap[process.arch]

    if (!platform || !arch) {
      return null
    }

    return `${platform}-${arch}`
  }

  private async downloadArchive(
    url: string,
    agent: AcpRegistryAgent,
    expectedSha256?: string
  ): Promise<DownloadedArchive> {
    const safeAgentId = sanitizeInstallSegment(agent.id, 'agent id')
    const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), `deepchat-acp-${safeAgentId}-`))
    try {
      const archiveName = path.basename(new URL(url).pathname)
      if (!archiveName) {
        throw new Error(`Invalid archive URL for ACP registry agent ${agent.id}`)
      }
      const archivePath = path.join(tempDir, archiveName)
      const response = await fetch(url, {
        signal: AbortSignal.timeout(ACP_BINARY_DOWNLOAD_TIMEOUT_MS)
      })
      if (!response.ok) {
        throw new Error(`Failed to download archive: ${response.status} ${response.statusText}`)
      }

      const archive = Buffer.from(await response.arrayBuffer())
      if (expectedSha256 !== undefined) {
        const normalizedSha256 = expectedSha256.trim().toLowerCase()
        if (!SHA256_PATTERN.test(normalizedSha256)) {
          throw new Error(`Invalid SHA-256 checksum for ACP registry agent ${agent.id}`)
        }
        const actualSha256 = createHash('sha256').update(archive).digest('hex')
        if (actualSha256 !== normalizedSha256) {
          throw new Error(`SHA-256 checksum mismatch for ACP registry agent ${agent.id}`)
        }
      }

      fs.writeFileSync(archivePath, archive)
      return { archivePath, tempDir }
    } catch (error) {
      fs.rmSync(tempDir, { recursive: true, force: true })
      throw error
    }
  }

  private async extractArchive(archivePath: string, targetDir: string, cmd: string): Promise<void> {
    const lowerName = archivePath.toLowerCase()

    if (lowerName.endsWith('.zip')) {
      const archiveData = fs.readFileSync(archivePath)
      const archive = unzipSync(archiveData)
      let modes: Map<string, number> | undefined
      if (process.platform !== 'win32') {
        try {
          modes = readZipFileModes(archiveData)
        } catch {
          modes = undefined
        }
      }
      Object.entries(archive).forEach(([entryPath, content]) => {
        const normalized = sanitizeRelativePath(entryPath)
        const outputPath = path.join(targetDir, normalized)
        if (entryPath.endsWith('/')) {
          ensureDir(outputPath)
          return
        }
        ensureDir(path.dirname(outputPath))
        fs.rmSync(outputPath, { force: true })
        fs.writeFileSync(outputPath, Buffer.from(content))
        const mode = modes?.get(entryPath)
        if (mode !== undefined) {
          try {
            fs.chmodSync(outputPath, mode)
          } catch {}
        }
      })
      return
    }

    if (TAR_ARCHIVE_EXTENSIONS.some((ext) => lowerName.endsWith(ext))) {
      this.validateTarEntries(archivePath)
      execFileSync('tar', ['-xf', archivePath, '-C', targetDir], {
        stdio: 'ignore'
      })
      return
    }

    const normalizedCmd = sanitizeRelativePath(cmd)
    const outputPath = path.join(targetDir, normalizedCmd)
    ensureDir(path.dirname(outputPath))
    fs.rmSync(outputPath, { force: true })
    fs.copyFileSync(archivePath, outputPath)
    if (process.platform !== 'win32') {
      fs.chmodSync(outputPath, 0o755)
    }
  }

  private validateTarEntries(archivePath: string): void {
    const listed = execFileSync('tar', ['-tf', archivePath], {
      encoding: 'utf-8'
    })
    const verboseListed = execFileSync('tar', ['-tvf', archivePath], {
      encoding: 'utf-8'
    })

    const entries = listed.split(/\r?\n/).filter((entry) => entry.trim().length > 0)
    const verboseEntries = verboseListed.split(/\r?\n/).filter((entry) => entry.trim().length > 0)

    if (entries.length !== verboseEntries.length) {
      throw new Error('Failed to validate tar archive entries')
    }

    entries.forEach((entry, index) => {
      const type = verboseEntries[index]?.[0]
      if (type !== '-' && type !== 'd') {
        throw new Error(`Unsupported tar entry type for ${entry}`)
      }
      sanitizeRelativePath(entry)
    })
  }
}

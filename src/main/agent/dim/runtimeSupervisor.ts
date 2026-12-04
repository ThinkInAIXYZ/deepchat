import { spawn, type ChildProcess } from 'node:child_process'
import { createHash, randomUUID } from 'node:crypto'
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createConnection } from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { ChildProcessRegistry } from '../shared/process/childProcessRegistry'
import { terminateProcessTree, waitForPidExit } from '../shared/process/processTree'
import { DimPluginClient, DimMethodError, DimConnectionError } from './pluginClient'
import type { DimProductGateway } from './productGateway'

export interface DimRuntimeDiagnostic {
  phase: string
  elapsedMs: number
  pid: number | null
  exitCode: number | null
  scopes: number
  detail?: string
  stderr?: string
}

export interface DimRuntimeOptions {
  runtimeRoot: string
  profileRoot: string
  nodeExecutable: string
  // Explicit testing profile; production always uses its private product home.
  profile?: 'product' | 'mock'
  startupTimeoutMs?: number
  gateway?: Pick<DimProductGateway, 'beginLaunch'>
  nativePlugins?: boolean
  contextBridge?: boolean
  diagnostic?(event: DimRuntimeDiagnostic): void
}

// The pinned rutis owner permits 10 s for plugin cleanup; its binary loader
// then adds a 2 s stop margin and up to 5 s for process exit. One daemon
// shutdown therefore cannot share the former 10 s individual-RPC deadline.
// Keep one bounded budget across acknowledgement and confirmed process exit.
const SHUTDOWN_BUDGET_MS = 30_000
const STARTUP_BUDGET_MS = 30_000

/**
 * True only when no server listens at a host's unique per-launch address. A timeout or any other
 * failure may be a busy live host, so it keeps the profile lock.
 */
function hostAddressIsAbsent(address: string): Promise<boolean> {
  return new Promise((resolve) => {
    const socket = createConnection(address)
    const settle = (absent: boolean) => {
      clearTimeout(timer)
      socket.destroy()
      resolve(absent)
    }
    const timer = setTimeout(() => settle(false), 1_000)
    socket.once('connect', () => settle(false))
    socket.once('error', (error: NodeJS.ErrnoException) =>
      settle(error.code === 'ENOENT' || error.code === 'ECONNREFUSED')
    )
  })
}

export interface DimStopOptions {
  ifIdle?: boolean
}

export class DimRuntimeSupervisor {
  private process: ChildProcess | null = null
  private connection: DimPluginClient | null = null
  private readonly scopedConnections = new Set<DimPluginClient>()
  private startedAt = 0
  private stderrTail = ''

  private diagnose(phase: string, detail?: string): void {
    try {
      this.options.diagnostic?.({
        phase,
        elapsedMs: this.startedAt ? Date.now() - this.startedAt : 0,
        pid: this.process?.pid ?? null,
        exitCode: this.exitCode,
        scopes: this.scopedConnections.size,
        ...(detail ? { detail, stderr: this.stderrTail } : {})
      })
    } catch {
      // Diagnostics must not interrupt native ownership or shutdown.
    }
  }
  private starting: Promise<DimPluginClient> | null = null
  private stopping: Promise<void> | null = null
  private maintenance: Promise<void> | null = null
  private recoveryFailure: Error | null = null
  private socketDirectory: string | null = null
  private exited: Promise<void> | null = null
  private exitCode: number | null = null
  private address: string | null = null
  private identity: { version: string; protocolVersion: number; pluginApiVersion: number } | null =
    null
  private readonly childRegistry: ChildProcessRegistry | null

  constructor(private readonly options: DimRuntimeOptions) {
    this.childRegistry =
      options.nativePlugins && options.profile !== 'mock'
        ? new ChildProcessRegistry({
            rootDir: path.join(options.profileRoot, 'child-processes'),
            terminate: (pid, record) => {
              const socketFlag = process.platform === 'win32' ? '--pipe' : '--unix'
              const address = record.commandLine[record.commandLine.indexOf(socketFlag) + 1]
              return address === record.recordId
                ? this.shutdownOrphan(pid, address)
                : Promise.resolve(false)
            }
          })
        : null
  }
  /** A storage coordinator gets a fresh product home and no desktop capabilities. */
  createIsolatedProfile(profileRoot: string): DimRuntimeSupervisor {
    if (!this.options.nativePlugins) throw new Error('Native profile operations are unavailable')
    return new DimRuntimeSupervisor({
      runtimeRoot: this.options.runtimeRoot,
      nodeExecutable: this.options.nodeExecutable,
      profileRoot,
      nativePlugins: true
    })
  }

  get usesNativePlugins(): boolean {
    return this.options.nativePlugins === true
  }
  get payloadRoot(): string {
    return path.resolve(this.options.profileRoot, 'dim/rust/deepchat-payloads')
  }

  start(): Promise<DimPluginClient> {
    if (this.recoveryFailure) return Promise.reject(this.recoveryFailure)
    if (this.maintenance) return this.maintenance.then(() => this.start())
    if (this.stopping) return this.stopping.then(() => this.start())
    if (this.starting) return this.starting
    if (this.connection) return Promise.resolve(this.connection)
    const starting =
      this.process && this.exitCode === null
        ? this.attach(this.address!, this.identity!)
        : this.terminate().then(() => this.launch())
    this.starting = starting
    void starting
      .finally(() => {
        if (this.starting === starting) this.starting = null
      })
      .catch(() => {})
    return starting
  }

  requireProfileRecovery(error: Error): void {
    this.recoveryFailure = new DimConnectionError(error.message, 'not-sent')
  }

  stop(options: DimStopOptions = {}): Promise<void> {
    if (this.stopping) return this.stopping
    const stopping = options.ifIdle ? this.shutdownIfIdle() : this.shutdown()
    this.stopping = stopping
    void stopping
      .finally(() => {
        if (this.stopping === stopping) this.stopping = null
      })
      .catch(() => {})
    return stopping
  }

  /** The callback owns a cold profile until it restores usable storage and returns. */
  async withStopped<T>(operation: () => Promise<T>, options: DimStopOptions = {}): Promise<T> {
    if (this.maintenance)
      return this.maintenance.then(
        () => this.withStopped(operation, options),
        () => this.withStopped(operation, options)
      )
    let release!: () => void
    let reject!: (error: unknown) => void
    const barrier = new Promise<void>((resolve, fail) => {
      release = resolve
      reject = fail
    })
    this.maintenance = barrier
    void barrier.catch(() => {})
    try {
      await this.stop(options)
      const result = await operation()
      if (this.maintenance === barrier) this.maintenance = null
      release()
      return result
    } catch (error) {
      if (this.maintenance === barrier) this.maintenance = null
      reject(
        new DimConnectionError(
          'Native storage maintenance failed; retry after recovery',
          'not-sent'
        )
      )
      throw error
    }
  }

  /** A caller-owned connection: closing it cancels only its own auxiliary calls. */
  async openConnection(): Promise<DimPluginClient> {
    await this.start()
    const client = await DimPluginClient.connect(this.address!)
    try {
      const hello = await client.call<{
        serverVersion: string
        protocolVersion: number
        daemonProfile: { kind: string }
      }>('hello', { protocolVersion: 4, clientKind: 'other', clientName: 'DeepChat auxiliary' })
      if (
        hello.serverVersion !== this.identity?.version ||
        hello.protocolVersion !== 4 ||
        hello.daemonProfile.kind !== (this.options.profile ?? 'product')
      )
        throw new Error('dim auxiliary host identity mismatch')
      this.scopedConnections.add(client)
      client.once('disconnected', () => this.scopedConnections.delete(client))
      return client
    } catch (error) {
      client.close()
      throw error
    }
  }

  private async launch(): Promise<DimPluginClient> {
    if (this.childRegistry) {
      const excludeRecordIds = new Set(
        this.childRegistry
          .list('dim-host')
          .filter((record) => record.ownerPid === process.pid)
          .map((record) => record.recordId)
      )
      const reaped = await this.childRegistry.reapStale('dim-host', {
        excludeRecordIds,
        maxRecordAgeMs: Number.POSITIVE_INFINITY
      })
      // An unattestable host may still be binding its per-launch address.
      for (const record of this.childRegistry.list('dim-host')) {
        if (
          !reaped.refused.includes(record.recordId) ||
          Date.now() - record.recordedAt < STARTUP_BUDGET_MS
        )
          continue
        if (await hostAddressIsAbsent(record.recordId))
          this.childRegistry.clear('dim-host', record.recordId)
      }
      if (this.childRegistry.list('dim-host').length)
        throw new DimConnectionError('The dim profile is in use by another host.', 'not-sent')
    }
    if (this.options.nativePlugins && this.options.profile === 'mock')
      throw new Error('Native product plugins require the product execution profile')
    if (this.options.contextBridge && (!this.options.nativePlugins || !this.options.gateway))
      throw new Error('Product context requires the native plugin host and desktop gateway')
    const { runtimeRoot, profileRoot, nodeExecutable } = this.options
    const plugins = path.resolve(runtimeRoot, 'plugins')
    const lock = JSON.parse(await readFile(path.join(plugins, 'runtime-lock.json'), 'utf8'))
    if (lock.schemaVersion !== 1 || lock.protocolVersion !== 4 || lock.pluginApiVersion !== 1) {
      throw new Error('Unsupported dim runtime/plugin lock')
    }
    const target = `${process.platform}-${process.arch}`
    if (!lock.artifacts[target]) throw new Error(`Unsupported dim runtime target: ${target}`)
    let executable = path.resolve(
      runtimeRoot,
      'releases',
      `${lock.version}-${target}`,
      'bin',
      process.platform === 'win32' ? 'dimcode.exe' : 'dimcode'
    )
    let native: { serverVersion: string; sourceRevision: string; bridgeVersion: string } | null =
      null
    if (this.options.nativePlugins) {
      const directory = path.resolve(runtimeRoot, 'native', target)
      const manifest = JSON.parse(await readFile(path.join(directory, 'manifest.json'), 'utf8'))
      const nativeLock = JSON.parse(
        await readFile(path.join(plugins, 'native-host-lock.json'), 'utf8')
      )
      const name = process.platform === 'win32' ? 'deepchat-dim-host.exe' : 'deepchat-dim-host'
      if (
        manifest.schemaVersion !== 1 ||
        manifest.target !== target ||
        manifest.executable !== name ||
        manifest.baseRelease !== lock.version ||
        manifest.sourceRevision !== lock.sourceCommit ||
        nativeLock.schemaVersion !== 1 ||
        nativeLock.baseRelease !== lock.version ||
        nativeLock.sourceRevision !== lock.sourceCommit ||
        manifest.serverVersion !== nativeLock.serverVersion ||
        manifest.bridgeVersion !== nativeLock.bridgeVersion ||
        manifest.storeFormat !== nativeLock.storeFormat ||
        !Number.isSafeInteger(nativeLock.storeFormat) ||
        nativeLock.storeFormat < 1 ||
        manifest.cargoLockSha256 !== nativeLock.cargoLockSha256 ||
        manifest.assemblyPatch?.path !== nativeLock.assemblyPatch.path ||
        manifest.assemblyPatch?.sha256 !== nativeLock.assemblyPatch.sha256 ||
        !Array.isArray(nativeLock.extensionPatches) ||
        JSON.stringify(manifest.extensionPatches) !== JSON.stringify(nativeLock.extensionPatches) ||
        manifest.apiVersion !== nativeLock.apiVersion ||
        manifest.apiVersion !== lock.pluginApiVersion
      )
        throw new Error('Invalid native dim plugin host manifest')
      executable = path.join(directory, name)
      const digest = createHash('sha256')
        .update(await readFile(executable))
        .digest('hex')
      if (digest !== manifest.sha256) throw new Error('Native dim plugin host checksum mismatch')
      if (manifest.nodeSha256 !== undefined) {
        const nodeDigest = createHash('sha256')
          .update(await readFile(nodeExecutable))
          .digest('hex')
        if (nodeDigest !== manifest.nodeSha256)
          throw new Error('Native dim Node runtime checksum mismatch')
      }
      native = manifest
    }
    const runtimeEntry = JSON.parse(
      await readFile(path.join(plugins, 'runtime-entry.json'), 'utf8')
    )
    const jsRuntime = path.resolve(plugins, runtimeEntry.relativePath)
    if (!jsRuntime.startsWith(plugins + path.sep))
      throw new Error('Invalid dim plugin runtime path')
    const home = path.resolve(profileRoot, 'dim')
    await mkdir(home, { recursive: true, mode: 0o700 })
    if (native) await mkdir(this.payloadRoot, { recursive: true, mode: 0o700 })
    const rowsFile = path.join(home, 'deepchat-plugin-rows.json')
    let address: string
    if (process.platform === 'win32') address = `\\\\.\\pipe\\deepchat-dim-${randomUUID()}`
    else {
      this.socketDirectory = await mkdtemp(path.join(os.tmpdir(), 'dc-dim-'))
      address = path.join(this.socketDirectory, 'host.sock')
    }
    await writeFile(
      rowsFile,
      JSON.stringify([
        {
          id: 'deepchat-host',
          name: path.join(plugins, 'modules/deepchat-host/index.mjs'),
          provides: {},
          config: {
            hostAddress: address,
            profile: this.options.profile ?? 'product'
          }
        },
        {
          id: 'deepchat-storage',
          name: path.join(plugins, 'modules/deepchat-storage/index.mjs'),
          provides: {},
          config: {
            hostAddress: address,
            profile: this.options.profile ?? 'product',
            rawHistory: native !== null
          }
        },
        ...(this.options.profile === 'mock'
          ? []
          : [
              {
                id: 'deepchat-model',
                name: path.join(plugins, 'modules/deepchat-host/model-calls.mjs'),
                provides: {},
                config: { hostAddress: address }
              }
            ])
      ]),
      { mode: 0o600 }
    )
    this.address = address
    const identity = native ? { ...lock, version: native.serverVersion, native } : lock
    this.identity = identity
    const args = [
      'app-server',
      '--home',
      path.join(home, 'rust'),
      '--no-ws',
      process.platform === 'win32' ? '--pipe' : '--unix',
      address,
      '--session-rows',
      rowsFile,
      '--node',
      path.resolve(nodeExecutable),
      '--js-runtime',
      jsRuntime
    ]
    if (this.options.profile === 'mock') args.push('--mock-model')
    else args.push('--product-home', home)
    const gateway = native ? await this.options.gateway?.beginLaunch() : undefined
    if (gateway) args.push('--deepchat-gateway', gateway.address)
    if (this.options.contextBridge) args.push('--deepchat-context')
    if (native) args.push('--deepchat-parent-stdin')
    const child = spawn(executable, args, {
      stdio: [native ? 'pipe' : 'ignore', 'ignore', this.options.diagnostic ? 'pipe' : 'ignore'],
      windowsHide: true
    })
    child.stdin?.on('error', () => {})
    if (gateway) child.stdin?.write(gateway.token + '\n')
    this.process = child
    this.exitCode = null
    this.startedAt = Date.now()
    this.stderrTail = ''
    child.stderr?.on('data', (chunk: Buffer) => {
      this.stderrTail = (this.stderrTail + chunk.toString()).slice(-32768)
    })
    this.diagnose('spawned')
    this.exited = new Promise((resolve) => {
      child.once('error', () => {
        this.childRegistry?.clear('dim-host', address)
        this.exitCode = -1
        resolve()
      })
      child.once('exit', (code, signal) => {
        this.childRegistry?.clear('dim-host', address)
        this.exitCode = code ?? -1
        // An unrequested non-zero exit is a crash; its stderr tail is the only native evidence.
        this.diagnose(
          'exited',
          code === 0 || this.stopping ? undefined : `dim host exited with ${signal ?? code}`
        )
        this.connection?.close()
        resolve()
      })
    })
    if (child.pid)
      void this.childRegistry?.record({
        subsystem: 'dim-host',
        recordId: address,
        pid: child.pid,
        child,
        commandLine: [executable, ...args]
      })
    try {
      return await this.attach(address, identity)
    } catch (error) {
      await this.terminate()
      throw error
    }
  }

  private async attach(
    address: string,
    lock: {
      version: string
      protocolVersion: number
      pluginApiVersion: number
      native?: { sourceRevision: string; bridgeVersion: string }
    }
  ): Promise<DimPluginClient> {
    let client: DimPluginClient | null = null
    const deadline = Date.now() + (this.options.startupTimeoutMs ?? STARTUP_BUDGET_MS)
    try {
      while (!client) {
        if (this.exitCode !== null) throw new Error(`dim exited during startup (${this.exitCode})`)
        if (Date.now() >= deadline) throw new Error('dim startup timed out')
        try {
          client = await DimPluginClient.connect(address, 200)
        } catch {
          await delay(30)
        }
      }
      const hello = await client.call<{
        serverVersion: string
        protocolVersion: number
        daemonProfile: { kind: string }
      }>(
        'hello',
        {
          protocolVersion: 4,
          clientKind: 'other',
          clientName: 'DeepChat'
        },
        Math.max(1, deadline - Date.now())
      )
      if (
        hello.serverVersion !== lock.version ||
        hello.protocolVersion !== lock.protocolVersion ||
        hello.daemonProfile.kind !== (this.options.profile ?? 'product')
      ) {
        throw new Error('dim host version mismatch')
      }
      for (const plugin of [
        'host',
        'storage',
        ...(this.options.profile === 'mock' ? [] : ['model'])
      ]) {
        while (true) {
          if (Date.now() >= deadline) throw new Error(`dim ${plugin} plugin did not become ready`)
          try {
            const result = await client.call<{ apiVersion: number; plugin: string }>(
              `deepchat.${plugin}.capabilities`,
              {},
              Math.max(1, deadline - Date.now())
            )
            if (
              result.apiVersion !== lock.pluginApiVersion ||
              result.plugin !== `deepchat-${plugin}`
            ) {
              throw new Error(`Incompatible dim ${plugin} plugin`)
            }
            break
          } catch (error) {
            if (
              !(error instanceof DimMethodError) ||
              (error.code !== -32601 &&
                (error.data as { appError?: string } | undefined)?.appError !== 'service_reloading')
            )
              throw error
            await delay(30)
          }
        }
      }
      if (lock.native) {
        const capability = await client.call<{
          plugin: string
          apiVersion: number
          sourceRevision: string
          bridgeVersion: string
        }>('deepchat.native.capabilities')
        if (
          capability.plugin !== 'deepchat-native' ||
          capability.apiVersion !== lock.pluginApiVersion ||
          capability.sourceRevision !== lock.native.sourceRevision ||
          capability.bridgeVersion !== lock.native.bridgeVersion
        )
          throw new Error('Native dim plugin provenance mismatch')
      }
      this.connection = client
      client.once('disconnected', () => {
        if (this.connection === client) this.connection = null
      })
      return client
    } catch (error) {
      client?.close()
      throw error
    }
  }

  private async shutdownOrphan(pid: number, address: string): Promise<boolean> {
    const client = await DimPluginClient.connect(address, 1000)
    const deadline = Date.now() + SHUTDOWN_BUDGET_MS
    try {
      const hello = await client.call<{ daemonProfile: { kind: string } }>(
        'hello',
        { protocolVersion: 4, clientKind: 'other', clientName: 'DeepChat' },
        Math.max(1, deadline - Date.now())
      )
      if (hello.daemonProfile.kind !== 'product') return false
      await this.requestIdleShutdown(client, deadline)
      return await waitForPidExit(pid, Math.max(0, deadline - Date.now()))
    } finally {
      client.close()
    }
  }

  private async requestIdleShutdown(client: DimPluginClient, deadline: number): Promise<void> {
    if (this.options.nativePlugins) {
      const readiness = await client.call<{ idle: boolean }>(
        'deepchat.storage.readiness',
        {},
        Math.max(1, deadline - Date.now())
      )
      if (typeof readiness.idle !== 'boolean') throw new Error('Invalid native profile readiness')
      if (!readiness.idle)
        throw new DimMethodError(-32000, 'Native profile has active work', {
          appError: 'daemon_busy'
        })
    }
    // Preserve scoped callers. The native decision is atomic with connection/attach admission
    // and checks running Sessions; daemon_busy leaves this host and its work untouched.
    await client.call('daemon.shutdown', { ifIdle: true }, Math.max(1, deadline - Date.now()))
  }

  private async shutdownIfIdle(): Promise<void> {
    if (this.starting) await this.starting.catch(() => {})
    if (!this.process || this.exitCode !== null) {
      await this.terminate()
      return
    }
    const client = this.connection ?? (await this.attach(this.address!, this.identity!))
    const deadline = Date.now() + SHUTDOWN_BUDGET_MS
    await this.requestIdleShutdown(client, deadline)
    const graceful = await Promise.race([
      this.exited!.then(() => this.exitCode === 0),
      delay(Math.max(0, deadline - Date.now()), undefined, { ref: false }).then(() => false)
    ])
    if (!graceful) throw new Error('dim idle shutdown did not complete; profile access is denied')
    client.close()
    await this.terminate()
  }

  private async shutdown(): Promise<void> {
    if (this.starting) await this.starting.catch(() => {})
    this.diagnose('shutdown requested')
    for (const connection of this.scopedConnections) connection.close()
    let client = this.connection
    if (!client && this.process && this.exitCode === null && this.address && this.identity) {
      client = await this.attach(this.address, this.identity).catch(() => null)
    }
    const wasRunning = this.process !== null && this.exitCode === null
    this.connection = null
    let graceful = false
    let failed = false
    let shutdownFailure: unknown
    const deadline = Date.now() + SHUTDOWN_BUDGET_MS
    try {
      if (client) {
        await client.call('daemon.shutdown', {}, SHUTDOWN_BUDGET_MS)
        this.diagnose('shutdown acknowledged')
        graceful = await Promise.race([
          this.exited!.then(() => this.exitCode === 0),
          delay(Math.max(0, deadline - Date.now()), undefined, { ref: false }).then(() => false)
        ])
      }
      if (!graceful && wasRunning) throw new Error('dim did not complete graceful shutdown')
    } catch (error) {
      failed = true
      shutdownFailure = error
      this.diagnose('shutdown failed', error instanceof Error ? error.message : String(error))
    }
    client?.close()
    try {
      await this.terminate()
    } catch (error) {
      if (failed)
        throw new AggregateError(
          [shutdownFailure, error],
          'dim shutdown and process cleanup failed'
        )
      throw error
    }
    if (failed) throw shutdownFailure
    this.diagnose('shutdown completed')
  }

  private async terminate(): Promise<void> {
    const child = this.process
    if (child && this.exitCode === null) {
      this.diagnose('forced termination requested')
      if (!(await terminateProcessTree(child))) {
        this.diagnose('forced termination failed', 'dim process tree did not terminate')
        throw new Error('dim process tree did not terminate')
      }
      await this.exited
    }
    this.process = null
    if (this.socketDirectory) await rm(this.socketDirectory, { recursive: true, force: true })
    this.socketDirectory = null
    this.address = null
    this.identity = null
  }
}

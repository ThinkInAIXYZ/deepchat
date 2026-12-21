import * as fs from 'node:fs'
import * as net from 'node:net'
import * as path from 'node:path'
import { dispatchDeepchatRoute, type RouteDispatcher } from '@/routes'
import { createNshRouteContext } from '@/routes/routeRegistry'
import type { PowerEventName } from '@/host/ports'
import {
  encodeFrame,
  HEADLESS_HANDSHAKE_TIMEOUT_MS,
  HEADLESS_PROTOCOL_VERSION,
  HeadlessFrameDecoder,
  verifyAuthToken,
  type HeadlessClientFrame,
  type HeadlessHelloAckFrame,
  type HeadlessHostCallbackResponseFrame,
  type HeadlessRpcRequestFrame,
  type HeadlessRpcResponseFrame,
  type HeadlessWindowKind
} from './protocol'
import type { ConnectedHeadlessClient, HeadlessEventFanout } from './eventFanout'
import type { HeadlessHostCallbackClient } from './hostCallbackClient'

export interface HeadlessIpcServerOptions {
  socketPath: string
  authToken: string
  coreVersion: string
  fanout: HeadlessEventFanout
  hostCallbacks: HeadlessHostCallbackClient
  handshakeTimeoutMs?: number
  onPowerEvent?: (event: PowerEventName) => void
  onShutdownRequested?: (reason: string) => Promise<void> | void
  onClientAuthenticated?: (client: ConnectedHeadlessClient) => void
  onClientDisconnected?: (client: ConnectedHeadlessClient) => void
  onClientPong?: (numericClientId: number) => void
}

function isWindowsNamedPipe(socketPath: string): boolean {
  return process.platform === 'win32' && socketPath.startsWith('\\\\.\\pipe\\')
}

function normalizeErrorCode(error: unknown): { code: string; message: string } {
  if (error instanceof Error) {
    const maybeCode = (error as Error & { code?: unknown }).code
    return {
      code: typeof maybeCode === 'string' && maybeCode.trim() ? maybeCode : 'ROUTE_ERROR',
      message: error.message || 'Unknown error'
    }
  }
  return {
    code: 'ROUTE_ERROR',
    message: String(error)
  }
}

export class HeadlessIpcServer {
  private server: net.Server | null = null
  private routeDispatcher: RouteDispatcher | null = null
  private readyPromise: Promise<void> = Promise.resolve()
  private shuttingDown = false
  private nextNumericClientId = 1
  private readonly openSockets = new Set<net.Socket>()

  constructor(private readonly options: HeadlessIpcServerOptions) {}

  setReadyGate(readyPromise: Promise<void>): void {
    this.readyPromise = readyPromise
  }

  bindRouteDispatcher(dispatcher: RouteDispatcher): void {
    this.routeDispatcher = dispatcher
  }

  beginShutdown(): void {
    this.shuttingDown = true
  }

  async listen(): Promise<void> {
    if (this.server) {
      return
    }
    const { socketPath } = this.options
    if (!isWindowsNamedPipe(socketPath)) {
      const parentDir = path.dirname(socketPath)
      fs.mkdirSync(parentDir, { recursive: true, mode: 0o700 })
      try {
        fs.chmodSync(parentDir, 0o700)
      } catch {
        // Ignore chmod failure on platforms/filesystems that do not support POSIX mode bits.
      }
      if (fs.existsSync(socketPath)) {
        fs.unlinkSync(socketPath)
      }
    }

    const server = net.createServer((socket) => {
      this.handleConnection(socket)
    })
    this.server = server

    await new Promise<void>((resolve, reject) => {
      const onError = (error: Error) => {
        server.off('listening', onListening)
        reject(error)
      }
      const onListening = () => {
        server.off('error', onError)
        if (!isWindowsNamedPipe(socketPath)) {
          try {
            fs.chmodSync(socketPath, 0o600)
          } catch {
            // ignore
          }
        }
        resolve()
      }
      server.once('error', onError)
      server.once('listening', onListening)
      server.listen(socketPath)
    })
  }

  sendPingToAll(ts = Date.now()): void {
    const encoded = encodeFrame({ type: 'ping', ts })
    for (const client of this.options.fanout.listClients()) {
      if (!client.socket.destroyed && client.socket.writable) {
        try {
          client.socket.write(encoded)
        } catch {
          // ignore
        }
      }
    }
  }

  async close(): Promise<void> {
    this.shuttingDown = true
    this.options.hostCallbacks.rejectAll('Headless IPC server closed')

    for (const socket of Array.from(this.openSockets)) {
      try {
        socket.destroy()
      } catch {
        // ignore
      }
    }
    this.openSockets.clear()

    const activeServer = this.server
    this.server = null
    if (activeServer) {
      await new Promise<void>((resolve) => {
        activeServer.close(() => resolve())
      })
    }

    if (!isWindowsNamedPipe(this.options.socketPath)) {
      try {
        if (fs.existsSync(this.options.socketPath)) {
          fs.unlinkSync(this.options.socketPath)
        }
      } catch {
        // ignore
      }
    }
  }

  private handleConnection(socket: net.Socket): void {
    this.openSockets.add(socket)
    let authenticatedClient: ConnectedHeadlessClient | null = null

    const handshakeTimeoutMs = this.options.handshakeTimeoutMs ?? HEADLESS_HANDSHAKE_TIMEOUT_MS
    const handshakeTimer = setTimeout(() => {
      if (!authenticatedClient && !socket.destroyed) {
        socket.destroy(new Error('Headless IPC handshake timed out'))
      }
    }, handshakeTimeoutMs)
    handshakeTimer.unref?.()

    const decoder = new HeadlessFrameDecoder(
      (rawFrame) => {
        const frame = rawFrame as Partial<HeadlessClientFrame>
        if (!authenticatedClient) {
          this.handleHandshakeFrame(socket, frame, handshakeTimer, (client) => {
            authenticatedClient = client
          })
          return
        }
        void this.handleAuthenticatedFrame(authenticatedClient, frame)
      },
      (error) => {
        clearTimeout(handshakeTimer)
        if (!socket.destroyed) {
          socket.destroy(error)
        }
      }
    )

    socket.on('data', (chunk) => {
      decoder.push(chunk)
    })

    const cleanup = () => {
      clearTimeout(handshakeTimer)
      this.openSockets.delete(socket)
      if (authenticatedClient) {
        const disconnected = authenticatedClient
        authenticatedClient = null
        this.options.fanout.unregisterClient(disconnected.numericClientId)
        this.options.hostCallbacks.rejectClientRequests(
          disconnected.numericClientId,
          `Headless IPC client "${disconnected.clientId}" disconnected`
        )
        this.options.onClientDisconnected?.(disconnected)
      }
    }

    socket.once('close', cleanup)
    socket.on('error', () => {
      // handled via close
    })
  }

  private handleHandshakeFrame(
    socket: net.Socket,
    frame: Partial<HeadlessClientFrame>,
    handshakeTimer: ReturnType<typeof setTimeout>,
    onAuthenticated: (client: ConnectedHeadlessClient) => void
  ): void {
    if (frame.type !== 'hello') {
      clearTimeout(handshakeTimer)
      socket.destroy(new Error('First headless IPC frame must be hello'))
      return
    }
    if (!verifyAuthToken(this.options.authToken, frame.token)) {
      clearTimeout(handshakeTimer)
      socket.destroy(new Error('Invalid headless IPC auth token'))
      return
    }
    if (frame.protocolVersion !== HEADLESS_PROTOCOL_VERSION) {
      clearTimeout(handshakeTimer)
      socket.destroy(new Error(`Unsupported headless protocol version: ${frame.protocolVersion}`))
      return
    }
    const clientId =
      typeof frame.clientId === 'string' && frame.clientId.trim().length > 0
        ? frame.clientId.trim()
        : `client-${this.nextNumericClientId}`
    const windowKind: HeadlessWindowKind = frame.windowKind === 'settings' ? 'settings' : 'main'
    const windowId =
      typeof frame.windowId === 'number' && Number.isInteger(frame.windowId)
        ? frame.windowId
        : windowKind === 'settings'
          ? 2
          : 1
    const capabilities = new Set<string>(
      Array.isArray(frame.capabilities)
        ? frame.capabilities.filter((cap): cap is string => typeof cap === 'string')
        : []
    )
    const numericClientId = this.nextNumericClientId++

    clearTimeout(handshakeTimer)
    const client: ConnectedHeadlessClient = {
      numericClientId,
      clientId,
      windowId,
      windowKind,
      capabilities,
      socket
    }
    this.options.fanout.registerClient(client)
    onAuthenticated(client)

    const ack: HeadlessHelloAckFrame = {
      type: 'hello_ack',
      ok: true,
      protocolVersion: HEADLESS_PROTOCOL_VERSION,
      coreVersion: this.options.coreVersion,
      pid: process.pid,
      numericClientId
    }
    this.writeSafe(socket, ack)
    this.options.onClientAuthenticated?.(client)
  }

  private async handleAuthenticatedFrame(
    client: ConnectedHeadlessClient,
    frame: Partial<HeadlessClientFrame>
  ): Promise<void> {
    switch (frame.type) {
      case 'req':
        await this.handleRpcRequest(client, frame as HeadlessRpcRequestFrame)
        return
      case 'host_res':
        this.options.hostCallbacks.handleResponse(frame as HeadlessHostCallbackResponseFrame)
        return
      case 'ping':
        this.writeSafe(client.socket, {
          type: 'pong',
          ts: typeof frame.ts === 'number' ? frame.ts : Date.now()
        })
        return
      case 'pong':
        this.options.onClientPong?.(client.numericClientId)
        return
      case 'power':
        if (
          frame.event === 'suspend' ||
          frame.event === 'resume' ||
          frame.event === 'unlock-screen'
        ) {
          this.options.onPowerEvent?.(frame.event)
        }
        return
      case 'shutdown': {
        this.beginShutdown()
        this.writeSafe(client.socket, { type: 'shutdown_ack', ok: true })
        await this.options.onShutdownRequested?.(
          typeof frame.reason === 'string' && frame.reason.trim()
            ? frame.reason.trim()
            : 'client-shutdown'
        )
        return
      }
      default:
        client.socket.destroy(new Error(`Unknown headless IPC frame type: ${String(frame.type)}`))
    }
  }

  private async handleRpcRequest(
    client: ConnectedHeadlessClient,
    frame: HeadlessRpcRequestFrame
  ): Promise<void> {
    if (typeof frame.id !== 'string' || typeof frame.route !== 'string') {
      client.socket.destroy(new Error('Malformed headless RPC request frame'))
      return
    }
    if (this.shuttingDown) {
      this.sendRpcResponse(client.socket, {
        type: 'res',
        id: frame.id,
        ok: false,
        error: {
          code: 'SHUTTING_DOWN',
          message: 'Headless core is shutting down'
        }
      })
      return
    }

    try {
      await this.readyPromise
    } catch (error) {
      this.sendRpcResponse(client.socket, {
        type: 'res',
        id: frame.id,
        ok: false,
        error: {
          code: 'CORE_INIT_FAILED',
          message: error instanceof Error ? error.message : String(error)
        }
      })
      return
    }

    if (!this.routeDispatcher || this.shuttingDown) {
      this.sendRpcResponse(client.socket, {
        type: 'res',
        id: frame.id,
        ok: false,
        error: {
          code: 'CORE_UNAVAILABLE',
          message: 'Headless route dispatcher is unavailable'
        }
      })
      return
    }

    const effectiveWindowId =
      typeof frame.windowId === 'number' && Number.isInteger(frame.windowId)
        ? frame.windowId
        : client.windowId
    const context = createNshRouteContext(
      client.clientId,
      client.numericClientId,
      effectiveWindowId
    )

    try {
      const output = await dispatchDeepchatRoute(
        this.routeDispatcher,
        frame.route,
        frame.input,
        context
      )
      this.sendRpcResponse(client.socket, {
        type: 'res',
        id: frame.id,
        ok: true,
        output
      })
    } catch (error) {
      this.sendRpcResponse(client.socket, {
        type: 'res',
        id: frame.id,
        ok: false,
        error: normalizeErrorCode(error)
      })
    }
  }

  private sendRpcResponse(socket: net.Socket, response: HeadlessRpcResponseFrame): void {
    this.writeSafe(socket, response)
  }

  private writeSafe(socket: net.Socket, frame: Parameters<typeof encodeFrame>[0]): void {
    if (socket.destroyed || !socket.writable) {
      return
    }
    try {
      socket.write(encodeFrame(frame))
    } catch {
      // ignore closed socket writes
    }
  }
}

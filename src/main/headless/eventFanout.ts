import type * as net from 'node:net'
import { DEEPCHAT_EVENT_CHANNEL } from '@shared/contracts/channels'
import type { HeadlessEventSink } from '@/app/coreShellAdapters'
import { encodeFrame, type HeadlessEventFrame, type HeadlessWindowKind } from './protocol'

const SOFT_BACKPRESSURE_BYTES = 8 * 1024 * 1024
const HARD_BACKPRESSURE_BYTES = 32 * 1024 * 1024

const COALESCABLE_EVENT_NAMES = new Set<string>(['chat.stream.updated'])

export interface ConnectedHeadlessClient {
  readonly numericClientId: number
  readonly clientId: string
  readonly windowId: number
  readonly windowKind: HeadlessWindowKind
  readonly capabilities: ReadonlySet<string>
  readonly socket: net.Socket
}

function unwrapEventChannel(
  channel: string,
  rawPayload: unknown
): { name: string; payload: unknown } {
  if (
    channel === DEEPCHAT_EVENT_CHANNEL &&
    rawPayload &&
    typeof rawPayload === 'object' &&
    typeof (rawPayload as { name?: unknown }).name === 'string'
  ) {
    const envelope = rawPayload as { name: string; payload?: unknown }
    return {
      name: envelope.name,
      payload: envelope.payload ?? null
    }
  }
  return {
    name: channel,
    payload: rawPayload ?? null
  }
}

export class HeadlessEventFanout implements HeadlessEventSink {
  private seq = 0
  private readonly clients = new Map<number, ConnectedHeadlessClient>()
  private readonly disconnectListeners = new Map<number, Set<() => void>>()

  registerClient(client: ConnectedHeadlessClient): void {
    this.clients.set(client.numericClientId, client)
  }

  unregisterClient(numericClientId: number): void {
    this.clients.delete(numericClientId)
    const listeners = this.disconnectListeners.get(numericClientId)
    if (listeners) {
      this.disconnectListeners.delete(numericClientId)
      for (const listener of listeners) {
        try {
          listener()
        } catch {
          // ignore listener errors during disconnect cleanup
        }
      }
    }
  }

  getClient(numericClientId: number): ConnectedHeadlessClient | undefined {
    return this.clients.get(numericClientId)
  }

  listClients(): ConnectedHeadlessClient[] {
    return Array.from(this.clients.values())
  }

  getConnectedClients(): ReadonlyArray<{
    clientId: number
    windowId: number
    kind: 'main' | 'settings'
  }> {
    return Array.from(this.clients.values()).map((client) => ({
      clientId: client.numericClientId,
      windowId: client.windowId,
      kind: client.windowKind
    }))
  }

  onClientDisconnected(clientId: number, listener: () => void): () => void {
    let listeners = this.disconnectListeners.get(clientId)
    if (!listeners) {
      listeners = new Set()
      this.disconnectListeners.set(clientId, listeners)
    }
    listeners.add(listener)
    return () => {
      listeners?.delete(listener)
      if (listeners && listeners.size === 0) {
        this.disconnectListeners.delete(clientId)
      }
    }
  }

  broadcast(channel: string, payload: unknown): void {
    const { name, payload: unwrapped } = unwrapEventChannel(channel, payload)
    const frame: HeadlessEventFrame = {
      type: 'event',
      seq: ++this.seq,
      channel,
      name,
      payload: unwrapped
    }
    const encoded = encodeFrame(frame)
    for (const client of this.clients.values()) {
      this.writeToClient(client, encoded, name)
    }
  }

  sendToClient(clientId: number, channel: string, payload: unknown): boolean {
    const client = this.clients.get(clientId)
    if (!client) {
      return false
    }
    const { name, payload: unwrapped } = unwrapEventChannel(channel, payload)
    const frame: HeadlessEventFrame = {
      type: 'event',
      seq: ++this.seq,
      channel,
      name,
      payload: unwrapped,
      targetWindowId: client.windowId
    }
    return this.writeToClient(client, encodeFrame(frame), name)
  }

  sendToWindow(windowId: number, channel: string, payload: unknown): boolean {
    const matching = Array.from(this.clients.values()).filter(
      (client) => client.windowId === windowId
    )
    if (matching.length === 0) {
      return false
    }
    const { name, payload: unwrapped } = unwrapEventChannel(channel, payload)
    const frame: HeadlessEventFrame = {
      type: 'event',
      seq: ++this.seq,
      channel,
      name,
      payload: unwrapped,
      targetWindowId: windowId
    }
    const encoded = encodeFrame(frame)
    let delivered = false
    for (const client of matching) {
      if (this.writeToClient(client, encoded, name)) {
        delivered = true
      }
    }
    return delivered
  }

  private writeToClient(
    client: ConnectedHeadlessClient,
    encoded: Buffer,
    eventName: string
  ): boolean {
    if (client.socket.destroyed || !client.socket.writable) {
      return false
    }
    if (client.socket.writableLength > HARD_BACKPRESSURE_BYTES) {
      client.socket.destroy(new Error('Headless IPC client exceeded hard backpressure limit'))
      return false
    }
    if (
      client.socket.writableLength > SOFT_BACKPRESSURE_BYTES &&
      COALESCABLE_EVENT_NAMES.has(eventName)
    ) {
      return false
    }
    try {
      client.socket.write(encoded)
      return true
    } catch {
      return false
    }
  }
}

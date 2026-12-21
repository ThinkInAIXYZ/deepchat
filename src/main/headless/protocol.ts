import { timingSafeEqual } from 'node:crypto'

export const HEADLESS_PROTOCOL_VERSION = 1
export const HEADLESS_MAX_FRAME_BYTES = 16 * 1024 * 1024 // 16 MiB
export const HEADLESS_HANDSHAKE_TIMEOUT_MS = 3_000

export type HeadlessWindowKind = 'main' | 'settings'

export type HeadlessHelloFrame = {
  type: 'hello'
  token: string
  protocolVersion: number
  clientId: string
  windowId?: number | null
  windowKind?: HeadlessWindowKind
  capabilities?: string[]
}

export type HeadlessHelloAckFrame = {
  type: 'hello_ack'
  ok: true
  protocolVersion: number
  coreVersion: string
  pid: number
  numericClientId: number
}

export type HeadlessRpcRequestFrame = {
  type: 'req'
  id: string
  route: string
  input?: unknown
  windowId?: number | null
}

export type HeadlessRpcResponseFrame =
  | {
      type: 'res'
      id: string
      ok: true
      output: unknown
    }
  | {
      type: 'res'
      id: string
      ok: false
      error: {
        code: string
        message: string
      }
    }

export type HeadlessEventFrame = {
  type: 'event'
  seq: number
  channel: string
  name: string
  payload: unknown
  targetWindowId?: number | null
}

export type HeadlessHostCallbackRequestFrame = {
  type: 'host_req'
  id: string
  method: string
  params?: unknown
}

export type HeadlessHostCallbackResponseFrame =
  | {
      type: 'host_res'
      id: string
      ok: true
      result?: unknown
    }
  | {
      type: 'host_res'
      id: string
      ok: false
      error: {
        code: string
        message: string
      }
    }

export type HeadlessPingFrame = {
  type: 'ping'
  ts: number
}

export type HeadlessPongFrame = {
  type: 'pong'
  ts: number
}

export type HeadlessPowerFrame = {
  type: 'power'
  event: 'suspend' | 'resume' | 'unlock-screen'
}

export type HeadlessShutdownFrame = {
  type: 'shutdown'
  reason?: string
}

export type HeadlessShutdownAckFrame = {
  type: 'shutdown_ack'
  ok: true
}

export type HeadlessClientFrame =
  | HeadlessHelloFrame
  | HeadlessRpcRequestFrame
  | HeadlessHostCallbackResponseFrame
  | HeadlessPingFrame
  | HeadlessPongFrame
  | HeadlessPowerFrame
  | HeadlessShutdownFrame

export type HeadlessServerFrame =
  | HeadlessHelloAckFrame
  | HeadlessRpcResponseFrame
  | HeadlessEventFrame
  | HeadlessHostCallbackRequestFrame
  | HeadlessPingFrame
  | HeadlessPongFrame
  | HeadlessShutdownAckFrame

export type HeadlessFrame = HeadlessClientFrame | HeadlessServerFrame

export function encodeFrame(frame: HeadlessFrame): Buffer {
  const payload = Buffer.from(JSON.stringify(frame), 'utf8')
  if (payload.byteLength === 0 || payload.byteLength > HEADLESS_MAX_FRAME_BYTES) {
    throw new RangeError(
      `Headless IPC frame size ${payload.byteLength} exceeds limit ${HEADLESS_MAX_FRAME_BYTES}`
    )
  }
  const header = Buffer.allocUnsafe(4)
  header.writeUInt32BE(payload.byteLength, 0)
  return Buffer.concat([header, payload])
}

export function verifyAuthToken(expected: string, received: unknown): boolean {
  if (typeof received !== 'string' || expected.length === 0) {
    return false
  }
  const expectedBuf = Buffer.from(expected, 'utf8')
  const receivedBuf = Buffer.from(received, 'utf8')
  if (expectedBuf.byteLength !== receivedBuf.byteLength) {
    return false
  }
  return timingSafeEqual(expectedBuf, receivedBuf)
}

export class HeadlessFrameDecoder {
  private buffer: Buffer = Buffer.alloc(0)

  constructor(
    private readonly onFrame: (frame: unknown) => void,
    private readonly onError: (error: Error) => void,
    private readonly maxFrameBytes = HEADLESS_MAX_FRAME_BYTES
  ) {}

  push(chunk: Buffer): void {
    if (chunk.byteLength === 0) {
      return
    }
    this.buffer = this.buffer.byteLength === 0 ? chunk : Buffer.concat([this.buffer, chunk])

    while (this.buffer.byteLength >= 4) {
      const length = this.buffer.readUInt32BE(0)
      if (length === 0 || length > this.maxFrameBytes) {
        this.buffer = Buffer.alloc(0)
        this.onError(new Error(`Invalid headless IPC frame length: ${length}`))
        return
      }
      if (this.buffer.byteLength < 4 + length) {
        return
      }
      const rawJson = this.buffer.subarray(4, 4 + length).toString('utf8')
      this.buffer = this.buffer.subarray(4 + length)
      let parsed: unknown
      try {
        parsed = JSON.parse(rawJson)
      } catch (error) {
        this.buffer = Buffer.alloc(0)
        this.onError(
          error instanceof Error ? error : new Error('Malformed JSON in headless IPC frame')
        )
        return
      }
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
        this.buffer = Buffer.alloc(0)
        this.onError(new Error('Headless IPC frame must be a JSON object'))
        return
      }
      this.onFrame(parsed)
    }
  }

  reset(): void {
    this.buffer = Buffer.alloc(0)
  }
}

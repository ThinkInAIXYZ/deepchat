import * as fs from 'node:fs'
import * as net from 'node:net'
import { DatabaseSync } from 'node:sqlite'
import { Worker } from 'node:worker_threads'
import { getStorageProxyConfig, type StorageProxyConfig } from './storageProxyConfig'

export interface RunResult {
  changes: number
  lastInsertRowid: number | bigint
}

export interface SqliteStatement<
  BindParameters extends unknown[] | Record<string, unknown> = unknown[],
  Result = unknown
> {
  run(...params: BindParameters extends unknown[] ? BindParameters : [BindParameters]): RunResult
  get(
    ...params: BindParameters extends unknown[] ? BindParameters : [BindParameters]
  ): Result | undefined
  all(...params: BindParameters extends unknown[] ? BindParameters : [BindParameters]): Result[]
  iterate(
    ...params: BindParameters extends unknown[] ? BindParameters : [BindParameters]
  ): IterableIterator<Result>
  pluck(toggleState?: boolean): this
  raw(toggleState?: boolean): this
  bind(...params: BindParameters extends unknown[] ? BindParameters : [BindParameters]): this
}

export type SqliteTransaction<F extends (...args: any[]) => any = (...args: any[]) => any> = F & {
  default: F
  deferred: F
  immediate: F
  exclusive: F
}

export interface SqliteOpenOptions {
  readonly?: boolean
  fileMustExist?: boolean
  timeout?: number
  verbose?: (message?: unknown, ...additionalArgs: unknown[]) => void
  password?: string
}

const SAB_SIZE = 4 * 1024 * 1024
const HEADER_INTS = 4 // [0]=state, [1]=len, [2]=total_chunks_or_more, [3]=is_error
const PAYLOAD_OFFSET = HEADER_INTS * 4
const MAX_CHUNK_BYTES = SAB_SIZE - PAYLOAD_OFFSET

const WORKER_SCRIPT = `
const net = require('node:net');
const { workerData } = require('node:worker_threads');

const { addr, token, sab } = workerData;
const ctrl = new Int32Array(sab, 0, ${HEADER_INTS});
const dataView = new Uint8Array(sab, ${PAYLOAD_OFFSET});
const [host, portStr] = addr.split(':');
const port = Number(portStr);

let socket = null;
let readBuf = Buffer.alloc(0);
let pendingResolve = null;
let pendingReject = null;

function encodeFrame(obj) {
  const body = Buffer.from(JSON.stringify(obj), 'utf8');
  const frame = Buffer.allocUnsafe(4 + body.length);
  frame.writeUInt32BE(body.length, 0);
  body.copy(frame, 4);
  return frame;
}

function tryConsumeFrame() {
  if (readBuf.length < 4) return;
  const len = readBuf.readUInt32BE(0);
  if (readBuf.length < 4 + len) return;
  const payload = readBuf.subarray(4, 4 + len);
  readBuf = readBuf.subarray(4 + len);
  const resolve = pendingResolve;
  pendingResolve = null;
  pendingReject = null;
  if (resolve) resolve(payload);
}

function connectAndAuth() {
  return new Promise((resolve, reject) => {
    const sock = net.createConnection({ host, port });
    sock.setNoDelay(true);
    let authed = false;
    let buf = Buffer.alloc(0);
    sock.once('error', (err) => {
      if (!authed) reject(err);
      else if (pendingReject) {
        const r = pendingReject;
        pendingResolve = null;
        pendingReject = null;
        r(err);
      }
    });
    sock.on('close', () => {
      socket = null;
      if (pendingReject) {
        const r = pendingReject;
        pendingResolve = null;
        pendingReject = null;
        r(new Error('StorageProxy socket closed'));
      }
    });
    sock.on('data', (chunk) => {
      if (!authed) {
        buf = Buffer.concat([buf, chunk]);
        if (buf.length >= 4) {
          const len = buf.readUInt32BE(0);
          if (buf.length >= 4 + len) {
            const ack = JSON.parse(buf.subarray(4, 4 + len).toString('utf8'));
            readBuf = buf.subarray(4 + len);
            authed = true;
            if (!ack.ok) {
              sock.destroy();
              reject(new Error('StorageProxy auth failed'));
            } else {
              socket = sock;
              resolve(sock);
            }
          }
        }
        return;
      }
      readBuf = Buffer.concat([readBuf, chunk]);
      tryConsumeFrame();
    });
    sock.once('connect', () => {
      sock.write(encodeFrame({ token }));
    });
  });
}

async function sendRpc(reqBuf) {
  if (!socket || socket.destroyed) {
    await connectAndAuth();
  }
  return await new Promise((resolve, reject) => {
    pendingResolve = resolve;
    pendingReject = reject;
    const frame = Buffer.allocUnsafe(4 + reqBuf.length);
    frame.writeUInt32BE(reqBuf.length, 0);
    reqBuf.copy(frame, 4);
    socket.write(frame);
  });
}

function writeResponseToSab(respBuf, isError) {
  let offset = 0;
  while (true) {
    const remaining = respBuf.length - offset;
    const chunkLen = Math.min(remaining, ${MAX_CHUNK_BYTES});
    if (chunkLen > 0) {
      respBuf.copy(dataView, 0, offset, offset + chunkLen);
    }
    offset += chunkLen;
    const hasMore = offset < respBuf.length ? 1 : 0;
    Atomics.store(ctrl, 1, chunkLen);
    Atomics.store(ctrl, 2, hasMore);
    Atomics.store(ctrl, 3, isError ? 1 : 0);
    Atomics.store(ctrl, 0, 2); // response chunk ready
    Atomics.notify(ctrl, 0, 1);
    if (!hasMore) break;
    // Wait for main thread to acknowledge chunk (state -> 3)
    while (Atomics.load(ctrl, 0) === 2) {
      Atomics.wait(ctrl, 0, 2);
    }
  }
}

async function loop() {
  while (true) {
    // Wait for request (state === 1)
    while (Atomics.load(ctrl, 0) !== 1) {
      Atomics.wait(ctrl, 0, Atomics.load(ctrl, 0));
    }
    const chunks = [];
    while (true) {
      const len = Atomics.load(ctrl, 1);
      const hasMore = Atomics.load(ctrl, 2);
      if (len > 0) {
        chunks.push(Buffer.from(dataView.subarray(0, len)));
      }
      if (!hasMore) break;
      Atomics.store(ctrl, 0, 4); // ready for next request chunk
      Atomics.notify(ctrl, 0, 1);
      while (Atomics.load(ctrl, 0) === 4) {
        Atomics.wait(ctrl, 0, 4);
      }
    }
    const reqBuf = Buffer.concat(chunks);
    try {
      const resp = await sendRpc(reqBuf);
      writeResponseToSab(resp, false);
    } catch (err) {
      const errBuf = Buffer.from(JSON.stringify({ ok: false, error: err instanceof Error ? err.message : String(err) }), 'utf8');
      writeResponseToSab(errBuf, true);
    }
  }
}

loop().catch(() => {});
`

class SyncProxyClient {
  private readonly sab: SharedArrayBuffer
  private readonly ctrl: Int32Array
  private readonly dataView: Uint8Array
  private readonly worker: Worker

  constructor(config: StorageProxyConfig) {
    this.sab = new SharedArrayBuffer(SAB_SIZE)
    this.ctrl = new Int32Array(this.sab, 0, HEADER_INTS)
    this.dataView = new Uint8Array(this.sab, PAYLOAD_OFFSET)
    this.worker = new Worker(WORKER_SCRIPT, {
      eval: true,
      workerData: { addr: config.addr, token: config.token, sab: this.sab }
    })
    this.worker.unref()
  }

  call<T = unknown>(method: string, params: Record<string, unknown>): T {
    const reqBuf = Buffer.from(JSON.stringify({ method, params }), 'utf8')
    let offset = 0
    while (true) {
      const remaining = reqBuf.length - offset
      const chunkLen = Math.min(remaining, MAX_CHUNK_BYTES)
      if (chunkLen > 0) {
        reqBuf.copy(this.dataView, 0, offset, offset + chunkLen)
      }
      offset += chunkLen
      const hasMore = offset < reqBuf.length ? 1 : 0
      Atomics.store(this.ctrl, 1, chunkLen)
      Atomics.store(this.ctrl, 2, hasMore)
      Atomics.store(this.ctrl, 0, 1) // request chunk ready
      Atomics.notify(this.ctrl, 0, 1)
      if (!hasMore) break
      while (Atomics.load(this.ctrl, 0) === 1) {
        Atomics.wait(this.ctrl, 0, 1)
      }
    }

    const respChunks: Buffer[] = []
    while (true) {
      while (Atomics.load(this.ctrl, 0) !== 2) {
        Atomics.wait(this.ctrl, 0, Atomics.load(this.ctrl, 0))
      }
      const len = Atomics.load(this.ctrl, 1)
      const hasMore = Atomics.load(this.ctrl, 2)
      if (len > 0) {
        respChunks.push(Buffer.from(this.dataView.subarray(0, len)))
      }
      if (!hasMore) {
        Atomics.store(this.ctrl, 0, 0)
        break
      }
      Atomics.store(this.ctrl, 0, 3) // ack chunk
      Atomics.notify(this.ctrl, 0, 1)
    }

    const parsed = JSON.parse(Buffer.concat(respChunks).toString('utf8')) as {
      ok: boolean
      result?: T
      error?: string
    }
    if (!parsed.ok) {
      throw new Error(parsed.error || `StorageProxy RPC failed: ${method}`)
    }
    return parsed.result as T
  }
}

let sharedSyncProxy: SyncProxyClient | null = null

function getSyncProxyClient(): SyncProxyClient | null {
  const cfg = getStorageProxyConfig()
  if (!cfg) return null
  if (!sharedSyncProxy) {
    sharedSyncProxy = new SyncProxyClient(cfg)
  }
  return sharedSyncProxy
}

/**
 * Executes an async StorageProxy RPC directly over TCP loopback (used for vector/knowledge/backup calls).
 */
export async function callStorageProxyAsync<T = unknown>(
  method: string,
  params: Record<string, unknown>
): Promise<T | null> {
  const cfg = getStorageProxyConfig()
  if (!cfg) return null
  const [host, portStr] = cfg.addr.split(':')
  const port = Number(portStr)

  const encode = (obj: unknown) => {
    const body = Buffer.from(JSON.stringify(obj), 'utf8')
    const out = Buffer.allocUnsafe(4 + body.length)
    out.writeUInt32BE(body.length, 0)
    body.copy(out, 4)
    return out
  }

  return await new Promise<T>((resolve, reject) => {
    const sock = net.createConnection({ host, port })
    sock.setNoDelay(true)
    let buf = Buffer.alloc(0)
    let authed = false

    const fail = (err: unknown) => {
      sock.destroy()
      reject(err instanceof Error ? err : new Error(String(err)))
    }

    sock.once('error', fail)
    sock.once('connect', () => {
      sock.write(encode({ token: cfg.token }))
    })
    sock.on('data', (chunk) => {
      buf = Buffer.concat([buf, chunk])
      while (buf.length >= 4) {
        const len = buf.readUInt32BE(0)
        if (buf.length < 4 + len) return
        const payload = JSON.parse(buf.subarray(4, 4 + len).toString('utf8')) as {
          ok: boolean
          result?: T
          error?: string
        }
        buf = buf.subarray(4 + len)
        if (!authed) {
          if (!payload.ok) {
            fail(new Error('StorageProxy authentication rejected'))
            return
          }
          authed = true
          sock.write(encode({ method, params }))
        } else {
          sock.end()
          if (!payload.ok) {
            reject(new Error(payload.error || `StorageProxy ${method} failed`))
          } else {
            resolve(payload.result as T)
          }
          return
        }
      }
    })
  })
}

function encodeSqlParamForProxy(value: unknown): unknown {
  if (value === undefined || value === null) return null
  if (typeof value === 'boolean') return value ? 1 : 0
  if (typeof value === 'bigint') return Number(value)
  if (Buffer.isBuffer(value)) return { $blobBase64: value.toString('base64') }
  if (value instanceof Uint8Array) {
    return {
      $blobBase64: Buffer.from(value.buffer, value.byteOffset, value.byteLength).toString('base64')
    }
  }
  return value
}

function decodeProxyValue(value: unknown): unknown {
  if (value === null || value === undefined) return value
  if (Array.isArray(value)) return value.map(decodeProxyValue)
  if (typeof value === 'object') {
    const rec = value as Record<string, unknown>
    if (typeof rec.$blobBase64 === 'string' && Object.keys(rec).length === 1) {
      return Buffer.from(rec.$blobBase64, 'base64')
    }
    const out: Record<string, unknown> = {}
    for (const [k, v] of Object.entries(rec)) {
      out[k] = decodeProxyValue(v)
    }
    return out
  }
  return value
}

/**
 * Rewrites `@name` / `$name` / `:name` named SQL parameters outside quoted literals
 * into positional `?` placeholders + ordered argument array so both rusqlite and node:sqlite
 * handle `better-sqlite3` named-object bindings identically.
 */
function rewriteNamedParams(
  sql: string,
  namedObj: Record<string, unknown>
): { sql: string; params: unknown[] } {
  const params: unknown[] = []
  let out = ''
  let i = 0
  while (i < sql.length) {
    const ch = sql[i]
    if (ch === "'" || ch === '"' || ch === '`') {
      const quote = ch
      out += ch
      i += 1
      while (i < sql.length) {
        const c = sql[i]
        out += c
        i += 1
        if (c === quote) {
          if (sql[i] === quote) {
            out += sql[i]
            i += 1
          } else {
            break
          }
        }
      }
      continue
    }
    if (ch === '-' && sql[i + 1] === '-') {
      while (i < sql.length && sql[i] !== '\n') {
        out += sql[i]
        i += 1
      }
      continue
    }
    if (
      (ch === '@' || ch === '$' || ch === ':') &&
      i + 1 < sql.length &&
      /[A-Za-z_]/.test(sql[i + 1])
    ) {
      let end = i + 2
      while (end < sql.length && /[A-Za-z0-9_]/.test(sql[end])) end += 1
      const key = sql.slice(i + 1, end)
      if (Object.prototype.hasOwnProperty.call(namedObj, key)) {
        out += '?'
        params.push(namedObj[key])
      } else if (Object.prototype.hasOwnProperty.call(namedObj, sql.slice(i, end))) {
        out += '?'
        params.push(namedObj[sql.slice(i, end)])
      } else {
        out += '?'
        params.push(null)
      }
      i = end
      continue
    }
    out += ch
    i += 1
  }
  return { sql: out, params }
}

function normalizeBindArgs(sql: string, rawArgs: unknown[]): { sql: string; params: unknown[] } {
  if (rawArgs.length === 0) return { sql, params: [] }
  if (rawArgs.length === 1) {
    const first = rawArgs[0]
    if (Array.isArray(first)) {
      return { sql, params: first }
    }
    if (
      first !== null &&
      typeof first === 'object' &&
      !Buffer.isBuffer(first) &&
      !(first instanceof Uint8Array)
    ) {
      return rewriteNamedParams(sql, first as Record<string, unknown>)
    }
  }
  return { sql, params: rawArgs }
}

function normalizeNodeSqliteParam(value: unknown): null | number | bigint | string | Uint8Array {
  if (value === undefined || value === null) return null
  if (typeof value === 'boolean') return value ? 1 : 0
  if (typeof value === 'number' || typeof value === 'bigint' || typeof value === 'string') {
    return value
  }
  if (Buffer.isBuffer(value)) {
    return new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
  }
  if (value instanceof Uint8Array) return value
  return String(value)
}

function normalizeNodeSqliteRow(row: unknown): unknown {
  if (row === null || row === undefined) return row
  if (typeof row === 'bigint') {
    return row >= BigInt(Number.MIN_SAFE_INTEGER) && row <= BigInt(Number.MAX_SAFE_INTEGER)
      ? Number(row)
      : row
  }
  if (row instanceof Uint8Array && !Buffer.isBuffer(row)) {
    return Buffer.from(row.buffer, row.byteOffset, row.byteLength)
  }
  if (Array.isArray(row)) {
    return row.map(normalizeNodeSqliteRow)
  }
  if (typeof row === 'object') {
    const out: Record<string, unknown> = {}
    for (const [k, v] of Object.entries(row as Record<string, unknown>)) {
      out[k] = normalizeNodeSqliteRow(v)
    }
    return out
  }
  return row
}

/**
 * Drop-in `better-sqlite3-multiple-ciphers` replacement.
 * - Under NSH host: routes 100% of SQL/SQLCipher calls synchronously over `StorageProxy` to Rust
 *   `deepchat-storage` (Single-Writer invariant — Node NEVER opens the SQLite file!).
 * - In standalone Vitest unit tests: uses Node 24's built-in `node:sqlite` (`DatabaseSync`).
 */
export class StorageProxyDatabase {
  public readonly name: string
  public open = true
  public readonly readonly: boolean
  public readonly memory: boolean
  private readonly proxy: SyncProxyClient | null
  private proxyHandleId: string | null = null
  private pendingPassword: string | undefined
  private localDb: DatabaseSync | null = null
  private localTxDepth = 0
  private changeNotifiers: Array<() => void> = []

  constructor(filename: string, options: SqliteOpenOptions = {}) {
    this.name = filename
    this.readonly = Boolean(options.readonly)
    this.memory = filename === ':memory:' || filename === ''
    this.pendingPassword = options.password
    this.proxy = !this.memory ? getSyncProxyClient() : null

    if (this.proxy) {
      // Lazy-open when password may be supplied immediately afterwards via `.key(buf)`.
      if (this.pendingPassword !== undefined) {
        this.ensureProxyOpen()
      }
    } else {
      this.localDb = new DatabaseSync(filename, {
        readOnly: this.readonly
      })
    }
  }

  get inTransaction(): boolean {
    if (!this.open) return false
    if (this.proxy) {
      if (!this.proxyHandleId) return false
      const res = this.proxy.call<{ inTransaction: boolean }>('db.inTransaction', {
        handleId: this.proxyHandleId
      })
      return Boolean(res.inTransaction)
    }
    return this.localTxDepth > 0
  }

  private ensureProxyOpen(): string {
    if (!this.open) {
      throw new Error('The database connection is not open')
    }
    if (this.proxyHandleId) return this.proxyHandleId
    if (!this.proxy) throw new Error('StorageProxy unavailable')
    const res = this.proxy.call<{ handleId: string }>('db.open', {
      dbPath: this.name,
      ...(this.pendingPassword ? { password: this.pendingPassword } : {})
    })
    this.proxyHandleId = res.handleId
    return this.proxyHandleId
  }

  key(buffer: Buffer | string): void {
    const pass = Buffer.isBuffer(buffer) ? buffer.toString('utf8') : String(buffer)
    this.pendingPassword = pass
    if (this.proxy) {
      if (this.proxyHandleId) {
        this.proxy.call('db.close', { handleId: this.proxyHandleId })
        this.proxyHandleId = null
      }
      this.ensureProxyOpen()
    }
  }

  rekey(buffer: Buffer | string): void {
    const nextPass = Buffer.isBuffer(buffer) ? buffer.toString('utf8') : String(buffer)
    if (this.proxy) {
      if (this.proxyHandleId) {
        this.proxy.call('db.close', { handleId: this.proxyHandleId })
        this.proxyHandleId = null
      }
      this.proxy.call('security.migrateEncryption', {
        dbPath: this.name,
        fromPassword: this.pendingPassword ?? null,
        toPassword: nextPass || null
      })
      this.pendingPassword = nextPass || undefined
      this.ensureProxyOpen()
    }
  }

  pragma(source: string, options?: { simple?: boolean }): unknown {
    const trimmed = source.trim()
    // `cipher='sqlcipher'` & `legacy=4` are applied natively by Rust `deepchat-storage` on `db.open`
    if (/^cipher\s*=/i.test(trimmed) || /^legacy\s*=/i.test(trimmed)) {
      return options?.simple ? undefined : []
    }
    if (this.proxy) {
      const handleId = this.ensureProxyOpen()
      const res = this.proxy.call<{ simple?: unknown; rows?: unknown[] }>('db.pragma', {
        handleId,
        pragma: trimmed,
        simple: Boolean(options?.simple)
      })
      if (options?.simple) {
        return decodeProxyValue(res.simple)
      }
      return decodeProxyValue(res.rows ?? [])
    }
    if (!this.localDb) throw new Error('The database connection is not open')
    const stmt = this.localDb.prepare(`PRAGMA ${trimmed}`)
    const rows = stmt.all().map((r) => normalizeNodeSqliteRow(r)) as Record<string, unknown>[]
    if (options?.simple) {
      if (rows.length === 0) return undefined
      const first = rows[0]
      const keys = Object.keys(first)
      return keys.length > 0 ? first[keys[0]] : undefined
    }
    return rows
  }

  exec(source: string): this {
    if (this.proxy) {
      const handleId = this.ensureProxyOpen()
      this.proxy.call('db.exec', { handleId, sql: source })
      this.fireChangeNotifiers()
      return this
    }
    if (!this.localDb) throw new Error('The database connection is not open')
    this.localDb.exec(source)
    return this
  }

  prepare<BindParameters extends unknown[] | Record<string, unknown> = unknown[], Result = unknown>(
    source: string
  ): SqliteStatement<BindParameters, Result> {
    let pluckMode = false
    let rawMode = false
    let boundArgs: unknown[] | null = null

    const resolveArgs = (callArgs: unknown[]) => {
      const effective = boundArgs ?? callArgs
      return normalizeBindArgs(source, effective)
    }

    const execRun = (...params: unknown[]) => {
      const { sql, params: normalized } = resolveArgs(params)
      if (this.proxy) {
        const handleId = this.ensureProxyOpen()
        const res = this.proxy.call<{ changes: number; lastInsertRowid: number }>('db.run', {
          handleId,
          sql,
          params: normalized.map(encodeSqlParamForProxy)
        })
        this.fireChangeNotifiers()
        return {
          changes: Number(res.changes ?? 0),
          lastInsertRowid: Number(res.lastInsertRowid ?? 0)
        }
      }
      if (!this.localDb) throw new Error('The database connection is not open')
      const stmt = this.localDb.prepare(sql)
      const res = stmt.run(...normalized.map(normalizeNodeSqliteParam))
      return {
        changes: Number(res.changes),
        lastInsertRowid:
          typeof res.lastInsertRowid === 'bigint'
            ? Number(res.lastInsertRowid)
            : res.lastInsertRowid
      }
    }

    const execGet = (...params: unknown[]): Result | undefined => {
      const { sql, params: normalized } = resolveArgs(params)
      if (this.proxy) {
        const handleId = this.ensureProxyOpen()
        const res = this.proxy.call<{ row?: unknown }>('db.get', {
          handleId,
          sql,
          params: normalized.map(encodeSqlParamForProxy),
          pluck: pluckMode,
          raw: rawMode
        })
        if (res.row === undefined) return undefined
        return decodeProxyValue(res.row) as Result
      }
      if (!this.localDb) throw new Error('The database connection is not open')
      const stmt = this.localDb.prepare(sql)
      const row = stmt.get(...normalized.map(normalizeNodeSqliteParam))
      if (row === undefined) return undefined
      const obj = normalizeNodeSqliteRow(row) as Record<string, unknown>
      if (pluckMode) {
        const firstKey = Object.keys(obj)[0]
        return (firstKey !== undefined ? obj[firstKey] : undefined) as Result
      }
      if (rawMode) {
        return Object.values(obj) as Result
      }
      return obj as Result
    }

    const execAll = (...params: unknown[]): Result[] => {
      const { sql, params: normalized } = resolveArgs(params)
      if (this.proxy) {
        const handleId = this.ensureProxyOpen()
        const res = this.proxy.call<{ rows: unknown[] }>('db.all', {
          handleId,
          sql,
          params: normalized.map(encodeSqlParamForProxy),
          pluck: pluckMode,
          raw: rawMode
        })
        return (decodeProxyValue(res.rows ?? []) as Result[]) ?? []
      }
      if (!this.localDb) throw new Error('The database connection is not open')
      const stmt = this.localDb.prepare(sql)
      const rows = stmt.all(...normalized.map(normalizeNodeSqliteParam))
      return rows.map((row) => {
        const obj = normalizeNodeSqliteRow(row) as Record<string, unknown>
        if (pluckMode) {
          const firstKey = Object.keys(obj)[0]
          return (firstKey !== undefined ? obj[firstKey] : undefined) as Result
        }
        if (rawMode) {
          return Object.values(obj) as Result
        }
        return obj as Result
      })
    }

    const statement: SqliteStatement<BindParameters, Result> = {
      pluck(toggleState = true) {
        pluckMode = Boolean(toggleState)
        if (pluckMode) rawMode = false
        return this
      },
      raw(toggleState = true) {
        rawMode = Boolean(toggleState)
        if (rawMode) pluckMode = false
        return this
      },
      bind(...params) {
        boundArgs = params as unknown[]
        return this
      },
      run: (...params) => execRun(...(params as unknown[])),
      get: (...params) => execGet(...(params as unknown[])),
      all: (...params) => execAll(...(params as unknown[])),
      *iterate(...params) {
        const rows = execAll(...(params as unknown[]))
        for (const row of rows) {
          yield row
        }
      }
    }

    return statement
  }

  transaction<F extends (...args: any[]) => any>(fn: F): SqliteTransaction<F> {
    const runWithMode = (
      mode: '' | 'DEFERRED' | 'IMMEDIATE' | 'EXCLUSIVE',
      args: Parameters<F>
    ): ReturnType<F> => {
      const nested = this.inTransaction
      const sp = nested ? `sp_${this.localTxDepth + 1}` : ''
      if (nested) {
        this.exec(`SAVEPOINT ${sp}`)
      } else {
        this.exec(mode ? `BEGIN ${mode}` : 'BEGIN')
      }
      this.localTxDepth += 1
      try {
        const result = fn(...args) as ReturnType<F>
        if (nested) {
          this.exec(`RELEASE SAVEPOINT ${sp}`)
        } else {
          this.exec('COMMIT')
        }
        this.localTxDepth = Math.max(0, this.localTxDepth - 1)
        return result
      } catch (err) {
        this.localTxDepth = Math.max(0, this.localTxDepth - 1)
        try {
          if (nested) {
            this.exec(`ROLLBACK TO SAVEPOINT ${sp}`)
            this.exec(`RELEASE SAVEPOINT ${sp}`)
          } else {
            this.exec('ROLLBACK')
          }
        } catch {
          // ignore rollback error
        }
        throw err
      }
    }

    const wrapper = ((...args: Parameters<F>) => runWithMode('', args)) as SqliteTransaction<F>
    wrapper.default = ((...args: Parameters<F>) => runWithMode('', args)) as F
    wrapper.deferred = ((...args: Parameters<F>) => runWithMode('DEFERRED', args)) as F
    wrapper.immediate = ((...args: Parameters<F>) => runWithMode('IMMEDIATE', args)) as F
    wrapper.exclusive = ((...args: Parameters<F>) => runWithMode('EXCLUSIVE', args)) as F
    return wrapper
  }

  function(
    name: string,
    optionsOrFn: { deterministic?: boolean; varargs?: boolean } | ((...args: unknown[]) => unknown),
    maybeFn?: (...args: unknown[]) => unknown
  ): this {
    const fn = typeof optionsOrFn === 'function' ? optionsOrFn : maybeFn
    if (!fn) return this
    const opts = typeof optionsOrFn === 'function' ? undefined : optionsOrFn
    if (name === 'deepchat_sync_notify') {
      this.changeNotifiers.push(() => {
        try {
          fn()
        } catch {
          // ignore
        }
      })
    }
    if (this.localDb) {
      this.localDb.function(
        name,
        { deterministic: Boolean(opts?.deterministic) },
        (...args: unknown[]) => {
          const res = fn(...args)
          return normalizeNodeSqliteParam(res)
        }
      )
    }
    return this
  }

  async backup(destinationFile: string): Promise<{ totalPages: number; remainingPages: number }> {
    if (this.proxy) {
      const handleId = this.ensureProxyOpen()
      this.proxy.call('db.backup', { handleId, destPath: destinationFile })
      return { totalPages: 1, remainingPages: 0 }
    }
    if (!this.localDb) throw new Error('The database connection is not open')
    this.localDb.exec('PRAGMA wal_checkpoint(TRUNCATE)')
    if (!this.memory && fs.existsSync(this.name)) {
      fs.copyFileSync(this.name, destinationFile)
    }
    return { totalPages: 1, remainingPages: 0 }
  }

  close(): this {
    if (!this.open) return this
    this.open = false
    if (this.proxy && this.proxyHandleId) {
      try {
        this.proxy.call('db.close', { handleId: this.proxyHandleId })
      } catch {
        // ignore close errors during shutdown
      }
      this.proxyHandleId = null
    }
    if (this.localDb) {
      try {
        this.localDb.close()
      } catch {
        // ignore
      }
      this.localDb = null
    }
    return this
  }

  private fireChangeNotifiers(): void {
    for (const notify of this.changeNotifiers) {
      notify()
    }
  }
}

export default StorageProxyDatabase

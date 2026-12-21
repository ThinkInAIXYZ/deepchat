import { randomBytes } from 'node:crypto'
import * as fs from 'node:fs'
import * as path from 'node:path'
import type { StoreLike } from '@/config/storeLike'

export interface JsonFileStoreOptions<TStore extends object> {
  name: string
  cwd: string
  defaults?: TStore
  accessPropertiesByDotNotation?: boolean
}

function cloneJson<T>(value: T): T {
  if (value === undefined) {
    return value
  }
  return JSON.parse(JSON.stringify(value)) as T
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value)
}

function splitDotPath(key: string): string[] {
  const segments: string[] = []
  let current = ''
  let escaping = false
  for (let i = 0; i < key.length; i += 1) {
    const ch = key[i]
    if (escaping) {
      current += ch
      escaping = false
    } else if (ch === '\\') {
      escaping = true
    } else if (ch === '.') {
      segments.push(current)
      current = ''
    } else {
      current += ch
    }
  }
  if (escaping) {
    current += '\\'
  }
  segments.push(current)
  return segments
}

function getByPath(target: Record<string, unknown>, key: string, useDot: boolean): unknown {
  if (!useDot || !key.includes('.')) {
    return target[key]
  }
  const parts = splitDotPath(key)
  let cursor: unknown = target
  for (const part of parts) {
    if (!isPlainRecord(cursor) || !(part in cursor)) {
      return undefined
    }
    cursor = cursor[part]
  }
  return cursor
}

function hasByPath(target: Record<string, unknown>, key: string, useDot: boolean): boolean {
  if (!useDot || !key.includes('.')) {
    return Object.prototype.hasOwnProperty.call(target, key)
  }
  const parts = splitDotPath(key)
  let cursor: unknown = target
  for (const part of parts) {
    if (!isPlainRecord(cursor) || !Object.prototype.hasOwnProperty.call(cursor, part)) {
      return false
    }
    cursor = cursor[part]
  }
  return true
}

function setByPath(
  target: Record<string, unknown>,
  key: string,
  value: unknown,
  useDot: boolean
): void {
  if (!useDot || !key.includes('.')) {
    if (value === undefined) {
      delete target[key]
    } else {
      target[key] = value
    }
    return
  }
  const parts = splitDotPath(key)
  let cursor: Record<string, unknown> = target
  for (let i = 0; i < parts.length - 1; i += 1) {
    const part = parts[i]
    if (part === '__proto__' || part === 'constructor' || part === 'prototype') {
      return
    }
    const existing = cursor[part]
    if (!isPlainRecord(existing)) {
      cursor[part] = {}
    }
    cursor = cursor[part] as Record<string, unknown>
  }
  const leaf = parts[parts.length - 1]
  if (leaf === '__proto__' || leaf === 'constructor' || leaf === 'prototype') {
    return
  }
  if (value === undefined) {
    delete cursor[leaf]
  } else {
    cursor[leaf] = value
  }
}

function deleteByPath(target: Record<string, unknown>, key: string, useDot: boolean): void {
  if (!useDot || !key.includes('.')) {
    delete target[key]
    return
  }
  const parts = splitDotPath(key)
  let cursor: unknown = target
  for (let i = 0; i < parts.length - 1; i += 1) {
    if (!isPlainRecord(cursor)) {
      return
    }
    cursor = cursor[parts[i]]
  }
  if (isPlainRecord(cursor)) {
    delete cursor[parts[parts.length - 1]]
  }
}

/**
 * Pure Node.js atomic JSON file store compatible with `electron-store` file paths,
 * JSON format, defaults, and dot-notation keys, with zero Electron dependencies.
 */
export class JsonFileStore<TStore extends object = Record<string, unknown>> implements StoreLike<
  TStore & Record<string, unknown>
> {
  readonly path: string
  private readonly defaults: Record<string, unknown>
  private readonly useDotNotation: boolean
  private data: Record<string, unknown>

  constructor(options: JsonFileStoreOptions<TStore>) {
    const safeName = options.name.endsWith('.json') ? options.name : `${options.name}.json`
    this.path = path.join(options.cwd, safeName)
    this.defaults = options.defaults ? cloneJson(options.defaults as Record<string, unknown>) : {}
    this.useDotNotation = options.accessPropertiesByDotNotation ?? true
    this.data = this.loadFromDisk()
  }

  get store(): TStore & Record<string, unknown> {
    this.data = this.loadFromDisk()
    return cloneJson(this.data) as TStore & Record<string, unknown>
  }

  set store(value: TStore & Record<string, unknown>) {
    this.data = isPlainRecord(value) ? cloneJson(value) : {}
    this.writeToDisk()
  }

  get<TValue = unknown>(key: string): TValue | undefined
  get<TValue = unknown>(key: string, defaultValue: TValue): TValue
  get<TValue = unknown>(key: string, defaultValue?: TValue): TValue | undefined {
    const value = getByPath(this.data, key, this.useDotNotation)
    if (value === undefined) {
      return defaultValue
    }
    return cloneJson(value) as TValue
  }

  set(key: string, value: unknown): void
  set(values: Record<string, unknown>): void
  set(keyOrValues: string | Record<string, unknown>, value?: unknown): void {
    if (typeof keyOrValues === 'string') {
      setByPath(this.data, keyOrValues, cloneJson(value), this.useDotNotation)
    } else if (isPlainRecord(keyOrValues)) {
      for (const [entryKey, entryValue] of Object.entries(keyOrValues)) {
        setByPath(this.data, entryKey, cloneJson(entryValue), this.useDotNotation)
      }
    }
    this.writeToDisk()
  }

  has(key: string): boolean {
    return hasByPath(this.data, key, this.useDotNotation)
  }

  delete(key: string): void {
    deleteByPath(this.data, key, this.useDotNotation)
    this.writeToDisk()
  }

  clear(): void {
    this.data = cloneJson(this.defaults)
    this.writeToDisk()
  }

  private loadFromDisk(): Record<string, unknown> {
    try {
      if (!fs.existsSync(this.path)) {
        return cloneJson(this.defaults)
      }
      const raw = fs.readFileSync(this.path, 'utf8')
      if (typeof raw !== 'string' || raw.trim().length === 0) {
        return cloneJson(this.defaults)
      }
      const parsed = JSON.parse(raw) as unknown
      if (!isPlainRecord(parsed)) {
        return cloneJson(this.defaults)
      }
      return {
        ...cloneJson(this.defaults),
        ...parsed
      }
    } catch {
      return cloneJson(this.defaults)
    }
  }

  private writeToDisk(): void {
    try {
      const directory = path.dirname(this.path)
      fs.mkdirSync(directory, { recursive: true })
      const serialized = `${JSON.stringify(this.data, null, '\t')}\n`
      const temporaryPath = `${this.path}.tmp-${process.pid}-${randomBytes(6).toString('hex')}`
      fs.writeFileSync(temporaryPath, serialized, 'utf8')
      fs.renameSync(temporaryPath, this.path)
    } catch {
      // Allow read-only or mocked fs test environments to continue operating in memory.
    }
  }
}

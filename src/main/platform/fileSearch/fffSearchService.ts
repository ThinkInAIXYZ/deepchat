import fs from 'node:fs/promises'
import path from 'node:path'
import { minimatch } from 'minimatch'
import { getHostPorts } from '@/host/runtime'

export type GrepMode = 'plain' | 'regex'

export type FffFileSearchHit = {
  path: string
  score: number
}

export type FffGrepHit = {
  path: string
  lineNumber: number
  snippet: string
  score: number
}

export type FffFindFilesOptions = {
  workspaceRoot: string
  pathScope?: string[]
  maxResults?: number
  currentFile?: string
  signal?: AbortSignal
}

export type FffGlobFilesOptions = {
  workspaceRoot: string
  maxResults?: number
  pageIndex?: number
  currentFile?: string
  signal?: AbortSignal
}

export type FffGrepOptions = {
  workspaceRoot: string
  pathScope?: string[]
  contextLines?: number
  maxResults?: number
  mode?: GrepMode
  signal?: AbortSignal
}

export type FffSearchSource = 'fff'

export type FffSearchMetadata = {
  source: FffSearchSource
  elapsedMs: number
  resultCount: number
}

type FffSearchServiceOptions = {
  scanTimeoutMs?: number
  maxCachedFinders?: number
  now?: () => number
}

export class FffSearchUnavailableError extends Error {
  constructor(message: string) {
    super(message)
    this.name = 'FffSearchUnavailableError'
  }
}

const DEFAULT_FIND_LIMIT = 50
const DEFAULT_GREP_LIMIT = 100
const MAX_FIND_LIMIT = 200
const MAX_GREP_LIMIT = 200
const MAX_GLOB_LIMIT = 1000
const MAX_CONTEXT_LINES = 5
const DEFAULT_EXCLUDES = new Set([
  '.git',
  'node_modules',
  '.DS_Store',
  'dist',
  'build',
  'out',
  '.turbo',
  '.next',
  '.nuxt',
  '.cache',
  'coverage'
])
const GLOB_PATTERN = /[*?[{]/
const WHITESPACE_PATTERN = /\s/
const REGEX_INTENT_PATTERN = /(^|[^\\])(?:\||\(\?|\[[^\]]+\]|\.\*|\.\+|\\[bBdDsSwW]|\^|\$)/

const clampInt = (value: number | undefined, fallback: number, max: number): number => {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback
  return Math.min(Math.max(Math.floor(value), 1), max)
}

const clampContextLines = (value: number | undefined): number => {
  if (typeof value !== 'number' || !Number.isFinite(value)) return 0
  return Math.min(Math.max(Math.floor(value), 0), MAX_CONTEXT_LINES)
}

const toPosixPath = (value: string): string => value.replace(/\\/g, '/')
const normalizeRoot = (workspaceRoot: string): string => path.resolve(workspaceRoot)
const hasWhitespace = (value: string): boolean => WHITESPACE_PATTERN.test(value)

const resolveGrepMode = (query: string, mode?: GrepMode): GrepMode =>
  mode ?? (REGEX_INTENT_PATTERN.test(query) ? 'regex' : 'plain')

const throwIfAborted = (signal?: AbortSignal): void => {
  if (!signal?.aborted) return
  if (typeof DOMException !== 'undefined') {
    throw new DOMException('Aborted', 'AbortError')
  }
  const error = new Error('Aborted')
  error.name = 'AbortError'
  throw error
}

export function normalizeFffPathConstraint(
  pathConstraint: string,
  workspaceRoot: string
): string | null {
  let trimmed = pathConstraint.trim()
  if (!trimmed) return null

  if (path.isAbsolute(trimmed)) {
    const relative = toPosixPath(path.relative(workspaceRoot, trimmed))
    if (relative === '') return null
    if (relative.startsWith('../') || relative === '..' || path.isAbsolute(relative)) {
      throw new FffSearchUnavailableError(
        `Path constraint must be inside the workspace: ${pathConstraint}`
      )
    }
    trimmed = relative
  }

  if (trimmed === '.' || trimmed === './') return null
  if (trimmed.startsWith('./')) trimmed = trimmed.slice(2)
  trimmed = toPosixPath(trimmed)

  if (hasWhitespace(trimmed)) {
    throw new FffSearchUnavailableError(
      `Path constraint contains whitespace and cannot be safely passed to FFF: ${pathConstraint}`
    )
  }

  const recursiveDir = trimmed.match(/^(.*)\/\*\*(?:\/\*)?$/)
  if (recursiveDir) {
    const dir = recursiveDir[1]
    if (dir && !GLOB_PATTERN.test(dir)) return `${dir}/`
  }
  if (trimmed.startsWith('/') || trimmed.endsWith('/')) return trimmed
  if (GLOB_PATTERN.test(trimmed)) return trimmed

  return trimmed
}

async function walkWorkspaceFallback(root: string, signal?: AbortSignal): Promise<string[]> {
  const results: string[] = []
  const queue = [root]
  let idx = 0
  while (idx < queue.length && results.length < 20_000) {
    throwIfAborted(signal)
    const dir = queue[idx++]
    let entries
    try {
      entries = await fs.readdir(dir, { withFileTypes: true })
    } catch {
      continue
    }
    for (const entry of entries) {
      if (DEFAULT_EXCLUDES.has(entry.name)) continue
      const full = path.join(dir, entry.name)
      if (entry.isDirectory()) {
        if (!entry.isSymbolicLink()) queue.push(full)
      } else if (entry.isFile()) {
        results.push(toPosixPath(path.relative(root, full)))
      }
    }
  }
  return results
}

function matchesAnyScope(relPath: string, scopes: string[]): boolean {
  if (scopes.length === 0) return true
  return scopes.some((scope) => {
    const clean = scope.replace(/\/+$/, '')
    if (GLOB_PATTERN.test(clean)) {
      return minimatch(relPath, clean, { dot: true })
    }
    return relPath === clean || relPath.startsWith(`${clean}/`)
  })
}

/**
 * High-speed workspace search service backed by Rust `deepchat-infra` (`ignore` + `globset` + `regex`)
 * over `HostPorts.nativeBridge`, with pure-Node fallback for standalone unit tests.
 * Retires `@ff-labs/fff-node` completely.
 */
export class FffSearchService {
  constructor(_options: FffSearchServiceOptions = {}) {}

  async findFiles(query: string, options: FffFindFilesOptions): Promise<FffFileSearchHit[]> {
    throwIfAborted(options.signal)
    const root = normalizeRoot(options.workspaceRoot)
    const trimmed = query.trim()
    if (!trimmed) throw new Error('Search query is required')
    const maxResults = clampInt(options.maxResults, DEFAULT_FIND_LIMIT, MAX_FIND_LIMIT)
    const scopes = (options.pathScope ?? [])
      .map((s) => normalizeFffPathConstraint(s, root))
      .filter((s): s is string => Boolean(s))

    const bridge = getHostPorts().nativeBridge
    if (bridge?.isAvailable('infra_search')) {
      const res = await bridge.request<{ hits: FffFileSearchHit[] }>(
        'search.findFiles',
        { workspaceRoot: root, query: trimmed, pathScope: scopes, maxResults },
        { capability: 'infra_search' }
      )
      return res?.hits ?? []
    }

    const files = await walkWorkspaceFallback(root, options.signal)
    const lowerQ = trimmed.toLowerCase()
    return files
      .filter((rel) => matchesAnyScope(rel, scopes) && rel.toLowerCase().includes(lowerQ))
      .map((rel) => ({
        path: rel,
        score: path.basename(rel).toLowerCase().startsWith(lowerQ) ? 200 : 100
      }))
      .sort((a, b) => b.score - a.score || a.path.localeCompare(b.path))
      .slice(0, maxResults)
  }

  async globFiles(pattern: string, options: FffGlobFilesOptions): Promise<FffFileSearchHit[]> {
    throwIfAborted(options.signal)
    const root = normalizeRoot(options.workspaceRoot)
    const maxResults = clampInt(options.maxResults, DEFAULT_FIND_LIMIT, MAX_GLOB_LIMIT)
    const pageIndex = Math.max(0, Math.floor(options.pageIndex ?? 0))
    const normalizedPattern = pattern.trim() || '**/*'

    const bridge = getHostPorts().nativeBridge
    if (bridge?.isAvailable('infra_search')) {
      const res = await bridge.request<{ hits: FffFileSearchHit[] }>(
        'search.globFiles',
        { workspaceRoot: root, pattern: normalizedPattern, maxResults, pageIndex },
        { capability: 'infra_search' }
      )
      return res?.hits ?? []
    }

    const files = await walkWorkspaceFallback(root, options.signal)
    const matched = files
      .filter((rel) =>
        normalizedPattern === '**/*' ? true : minimatch(rel, normalizedPattern, { dot: true })
      )
      .sort()
    const start = pageIndex * maxResults
    return matched.slice(start, start + maxResults).map((rel) => ({ path: rel, score: 100 }))
  }

  async grep(query: string, options: FffGrepOptions): Promise<FffGrepHit[]> {
    throwIfAborted(options.signal)
    const root = normalizeRoot(options.workspaceRoot)
    const trimmed = query.trim()
    if (!trimmed) throw new Error('Search query is required')
    const maxResults = clampInt(options.maxResults, DEFAULT_GREP_LIMIT, MAX_GREP_LIMIT)
    const contextLines = clampContextLines(options.contextLines)
    const mode = resolveGrepMode(trimmed, options.mode)
    const scopes = (options.pathScope ?? [])
      .map((s) => normalizeFffPathConstraint(s, root))
      .filter((s): s is string => Boolean(s))

    const bridge = getHostPorts().nativeBridge
    if (bridge?.isAvailable('infra_search')) {
      const res = await bridge.request<{ hits: FffGrepHit[] }>(
        'search.grep',
        { workspaceRoot: root, query: trimmed, pathScope: scopes, contextLines, maxResults, mode },
        { capability: 'infra_search' }
      )
      return res?.hits ?? []
    }

    const files = await walkWorkspaceFallback(root, options.signal)
    const flags = /[A-Z]/.test(trimmed) ? '' : 'i'
    const matcher =
      mode === 'regex'
        ? new RegExp(trimmed, flags)
        : new RegExp(trimmed.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), flags)
    const hits: FffGrepHit[] = []

    for (const rel of files) {
      throwIfAborted(options.signal)
      if (!matchesAnyScope(rel, scopes)) continue
      try {
        const content = await fs.readFile(path.join(root, rel), 'utf8')
        const lines = content.split(/\r\n|\n|\r/)
        for (let i = 0; i < lines.length; i += 1) {
          if (matcher.test(lines[i])) {
            const start = Math.max(0, i - contextLines)
            const end = Math.min(lines.length, i + contextLines + 1)
            hits.push({
              path: rel,
              lineNumber: i + 1,
              snippet: lines.slice(start, end).join('\n').trimEnd(),
              score: 100
            })
            if (hits.length >= maxResults) return hits
          }
        }
      } catch {
        // ignore unreadable/binary files
      }
    }
    return hits
  }

  destroyAll(): void {
    // Stateless proxy; native Rust search requires no persistent finder handles.
  }
}

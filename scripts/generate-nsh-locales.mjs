#!/usr/bin/env node

/**
 * Single-source i18n converter:
 * Reads `apps/desktop-nsh/i18n/<locale>/*.json` (24 locales) and emits
 * `apps/desktop-nsh/locales/<locale>.json` (rust-i18n v1 nested JSON)
 * plus `apps/desktop-nsh/locales/en.json` as the rust-i18n base fallback.
 *
 * Rules:
 * - `apps/desktop-nsh/i18n/` is the ONLY human-edited translation source.
 * - Converts `{identifier}` interpolation to rust-i18n `%{identifier}`.
 * - Supports `--check` for CI drift detection.
 */

import * as fs from 'node:fs'
import * as path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const scriptDir = path.dirname(fileURLToPath(import.meta.url))
export const repoRoot = path.resolve(scriptDir, '..')
export const sourceI18nRoot = path.join(repoRoot, 'apps', 'desktop-nsh', 'i18n')
export const targetLocalesRoot = path.join(repoRoot, 'apps', 'desktop-nsh', 'locales')

/**
 * Converts vue-i18n `{name}` placeholders to rust-i18n `%{name}`.
 * Preserves literal escaped braces (`'{'`, `'}'`), doubled `{{...}}`,
 * and JSON-like objects (e.g. `{"a": 1}`).
 */
export function convertVueI18nStringToRustI18n(input) {
  if (typeof input !== 'string') {
    return input
  }
  // Protect vue-i18n literal single-quoted braces like '{' or '}'
  const literals = []
  let text = input.replace(/'([{}])'/g, (_match, brace) => {
    const token = `\u0000BRACE_${literals.length}\u0000`
    literals.push(brace)
    return token
  })

  // Convert single-brace identifier placeholders `{foo}`, `{foo_bar}`, `{0}`
  // while avoiding `{{foo}}`, `%{foo}`, or `{ "key": ... }`.
  text = text.replace(
    /(^|[^%{])\{([A-Za-z0-9_]+)\}(?!\})/g,
    (_match, prefix, name) => `${prefix}%{${name}}`
  )

  // Restore literal braces
  text = text.replace(/\u0000BRACE_(\d+)\u0000/g, (_match, idx) => literals[Number(idx)] ?? '')
  return text
}

function convertNode(value, stats, keyPath) {
  if (typeof value === 'string') {
    if (value.includes(' | ')) {
      stats.pluralLikeKeys.push(keyPath)
    }
    stats.stringCount += 1
    return convertVueI18nStringToRustI18n(value)
  }
  if (Array.isArray(value)) {
    return value.map((item, idx) => convertNode(item, stats, `${keyPath}[${idx}]`))
  }
  if (value && typeof value === 'object') {
    const out = {}
    for (const key of Object.keys(value).sort()) {
      out[key] = convertNode(value[key], stats, keyPath ? `${keyPath}.${key}` : key)
    }
    return out
  }
  return value
}

function normalizeLineEndings(content) {
  return content.replace(/\r\n/g, '\n')
}

function extractOthersFromIndexTs(indexTsPath) {
  if (!fs.existsSync(indexTsPath)) {
    return {}
  }
  const source = normalizeLineEndings(fs.readFileSync(indexTsPath, 'utf8'))
  const match = source.match(/const\s+others\s*=\s*(\{[\s\S]*?\n\})/m)
  if (!match) {
    return {}
  }
  const block = match[1]
  const out = {}
  // Extract simple key: 'value' or key:\n    'value' entries safely without eval.
  const entryRe =
    /^\s*([A-Za-z0-9_]+)\s*:\s*\n?\s*(['"])((?:\\.|(?!\2).)*)\2\s*,?\s*$/gm
  let m
  while ((m = entryRe.exec(block)) !== null) {
    const [, key, quote, rawValue] = m
    try {
      const jsonStr =
        quote === '"'
          ? `"${rawValue}"`
          : `"${rawValue.replace(/\\'/g, "'").replace(/"/g, '\\"')}"`
      out[key] = JSON.parse(jsonStr)
    } catch {
      out[key] = rawValue
    }
  }
  return out
}

export function discoverSourceLocales(i18nRoot = sourceI18nRoot) {
  return fs
    .readdirSync(i18nRoot, { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name)
    .sort()
}

export function buildLocaleBundle(localeDir, canonicalOthers = null) {
  const stats = { stringCount: 0, pluralLikeKeys: [] }
  const merged = {}

  const entries = fs
    .readdirSync(localeDir, { withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith('.json'))
    .map((entry) => entry.name)
    .sort()

  for (const fileName of entries) {
    const namespace = fileName.slice(0, -'.json'.length)
    const raw = JSON.parse(fs.readFileSync(path.join(localeDir, fileName), 'utf8'))
    merged[namespace] = convertNode(raw, stats, namespace)
  }

  const others = extractOthersFromIndexTs(path.join(localeDir, 'index.ts'))
  const targetKeys = canonicalOthers ? Object.keys(canonicalOthers).sort() : Object.keys(others).sort()
  for (const key of targetKeys) {
    const value = Object.prototype.hasOwnProperty.call(others, key)
      ? others[key]
      : canonicalOthers?.[key]
    if (value !== undefined) {
      merged[key] = convertNode(value, stats, key)
    }
  }

  return { bundle: merged, stats }
}

export function generateNshLocales(options = {}) {
  const check = Boolean(options.check)
  const i18nRoot = options.i18nRoot ?? sourceI18nRoot
  const outRoot = options.outRoot ?? targetLocalesRoot

  const locales = discoverSourceLocales(i18nRoot)
  const canonicalOthers = extractOthersFromIndexTs(path.join(i18nRoot, 'en-US', 'index.ts'))
  const expectedFiles = new Map()
  let totalStrings = 0
  let totalPluralLike = 0

  for (const locale of locales) {
    const { bundle, stats } = buildLocaleBundle(path.join(i18nRoot, locale), canonicalOthers)
    const serialized = `${JSON.stringify(bundle, null, 2)}\n`
    expectedFiles.set(`${locale}.json`, serialized)
    totalStrings += stats.stringCount
    totalPluralLike += stats.pluralLikeKeys.length
    if (locale === 'en-US') {
      // rust-i18n falls back to base `en` when region subtag lookup misses
      expectedFiles.set('en.json', serialized)
    }
  }

  if (check) {
    const diffs = []
    if (!fs.existsSync(outRoot)) {
      diffs.push(`Missing output directory: ${path.relative(repoRoot, outRoot)}`)
    } else {
      const existing = fs
        .readdirSync(outRoot)
        .filter((f) => f.endsWith('.json'))
        .sort()
      for (const file of existing) {
        if (!expectedFiles.has(file)) {
          diffs.push(`Unexpected stale locale file: ${file}`)
        }
      }
      for (const [file, expected] of expectedFiles.entries()) {
        const fullPath = path.join(outRoot, file)
        if (!fs.existsSync(fullPath)) {
          diffs.push(`Missing locale file: ${file}`)
        } else {
          const actual = fs.readFileSync(fullPath, 'utf8')
          if (normalizeLineEndings(actual) !== normalizeLineEndings(expected)) {
            diffs.push(`Out-of-date locale file: ${file}`)
          }
        }
      }
    }

    if (diffs.length > 0) {
      throw new Error(
        `NSH locale files are out of sync with apps/desktop-nsh/i18n/:\n${diffs.map((d) => `  - ${d}`).join('\n')}\nRun: node scripts/generate-nsh-locales.mjs`
      )
    }
    return {
      localeCount: locales.length,
      fileCount: expectedFiles.size,
      totalStrings,
      totalPluralLike
    }
  }

  fs.mkdirSync(outRoot, { recursive: true })
  // Remove stale json files
  for (const existing of fs.readdirSync(outRoot)) {
    if (existing.endsWith('.json') && !expectedFiles.has(existing)) {
      fs.unlinkSync(path.join(outRoot, existing))
    }
  }
  for (const [file, content] of expectedFiles.entries()) {
    fs.writeFileSync(path.join(outRoot, file), content, 'utf8')
  }

  return {
    localeCount: locales.length,
    fileCount: expectedFiles.size,
    totalStrings,
    totalPluralLike
  }
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  const check = process.argv.includes('--check')
  try {
    const summary = generateNshLocales({ check })
    console.log(
      `NSH locales ${check ? 'check passed' : 'generated'}: ${summary.localeCount} source locales -> ${summary.fileCount} files (${summary.totalStrings} entries, ${summary.totalPluralLike} pipe-separated strings preserved).`
    )
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error))
    process.exitCode = 1
  }
}

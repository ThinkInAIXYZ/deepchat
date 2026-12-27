import * as fs from 'node:fs'
import * as os from 'node:os'
import * as path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  convertVueI18nStringToRustI18n,
  generateNshLocales
} from '../../../scripts/generate-nsh-locales.mjs'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

const tempDirs: string[] = []

afterEach(() => {
  while (tempDirs.length > 0) {
    fs.rmSync(tempDirs.pop()!, { recursive: true, force: true })
  }
})

describe('generate-nsh-locales', () => {
  it('converts vue-i18n placeholders to rust-i18n while preserving escaped braces and JSON', () => {
    expect(convertVueI18nStringToRustI18n('Hello {name}, {count} items')).toBe(
      'Hello %{name}, %{count} items'
    )
    expect(convertVueI18nStringToRustI18n('Already %{name}')).toBe('Already %{name}')
    expect(convertVueI18nStringToRustI18n("Literal '{' and '}' braces")).toBe(
      'Literal { and } braces'
    )
    expect(convertVueI18nStringToRustI18n('Double {{raw}} preserved')).toBe(
      'Double {{raw}} preserved'
    )
    expect(convertVueI18nStringToRustI18n('Example: {"key": "value"}')).toBe(
      'Example: {"key": "value"}'
    )
  })

  it('generates and passes --check on a synthetic multi-locale tree', () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-nsh-locales-'))
    tempDirs.push(root)
    const srcRoot = path.join(root, 'src')
    const outRoot = path.join(root, 'out')
    fs.mkdirSync(path.join(srcRoot, 'en-US'), { recursive: true })
    fs.mkdirSync(path.join(srcRoot, 'zh-CN'), { recursive: true })
    fs.writeFileSync(
      path.join(srcRoot, 'en-US', 'common.json'),
      JSON.stringify({ greeting: 'Hi {user}' })
    )
    fs.writeFileSync(
      path.join(srcRoot, 'zh-CN', 'common.json'),
      JSON.stringify({ greeting: '你好 {user}' })
    )

    const gen = generateNshLocales({ i18nRoot: srcRoot, outRoot, check: false })
    expect(gen.localeCount).toBe(2)
    expect(gen.fileCount).toBe(3) // en-US, zh-CN, en fallback

    const zhOut = JSON.parse(fs.readFileSync(path.join(outRoot, 'zh-CN.json'), 'utf8')) as {
      common: { greeting: string }
    }
    expect(zhOut.common.greeting).toBe('你好 %{user}')

    expect(() => generateNshLocales({ i18nRoot: srcRoot, outRoot, check: true })).not.toThrow()
  })

  it('passes --check when checked-out locale files and index.ts use Windows CRLF endings', () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-nsh-locales-crlf-'))
    tempDirs.push(root)
    const srcRoot = path.join(root, 'src')
    const outRoot = path.join(root, 'out')
    fs.mkdirSync(path.join(srcRoot, 'en-US'), { recursive: true })
    fs.writeFileSync(
      path.join(srcRoot, 'en-US', 'common.json'),
      '{\r\n  "greeting": "Hi {user}"\r\n}\r\n',
      'utf8'
    )
    fs.writeFileSync(
      path.join(srcRoot, 'en-US', 'index.ts'),
      "const others = {\r\n  appName: 'DeepChat'\r\n}\r\n",
      'utf8'
    )

    generateNshLocales({ i18nRoot: srcRoot, outRoot, check: false })

    // Simulate Windows git checkout with core.autocrlf=true converting emitted files to CRLF.
    for (const file of fs.readdirSync(outRoot)) {
      const fullPath = path.join(outRoot, file)
      const crlf = fs.readFileSync(fullPath, 'utf8').replace(/\n/g, '\r\n')
      fs.writeFileSync(fullPath, crlf, 'utf8')
    }

    expect(() => generateNshLocales({ i18nRoot: srcRoot, outRoot, check: true })).not.toThrow()

    // Real content drift must still fail --check even with CRLF endings.
    const enPath = path.join(outRoot, 'en-US.json')
    fs.writeFileSync(
      enPath,
      fs.readFileSync(enPath, 'utf8').replace('Hi %{user}', 'Drifted %{user}'),
      'utf8'
    )
    expect(() => generateNshLocales({ i18nRoot: srcRoot, outRoot, check: true })).toThrow(
      /Out-of-date locale file: en-US\.json/
    )
  })
})

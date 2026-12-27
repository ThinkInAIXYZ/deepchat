import * as fs from 'node:fs'
import * as os from 'node:os'
import * as path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { generateNshIcons } from '../../../scripts/generate-nsh-icons.mjs'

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

describe('generate-nsh-icons', () => {
  it('passes --check when generated SVG icons and registry use Windows CRLF endings', () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-nsh-icons-crlf-'))
    tempDirs.push(root)
    const iconsOutDir = path.join(root, 'icons')
    const registryOutPath = path.join(root, 'iconRegistry.generated.ts')
    const iconNames = ['check', 'settings', 'x']

    const result = generateNshIcons({
      check: false,
      iconsOutDir,
      registryOutPath,
      iconNames
    })
    expect(result.count).toBe(3)

    // Convert every SVG and the generated TypeScript registry to CRLF.
    for (const file of fs.readdirSync(iconsOutDir)) {
      const fullPath = path.join(iconsOutDir, file)
      const crlf = fs.readFileSync(fullPath, 'utf8').replace(/\n/g, '\r\n')
      fs.writeFileSync(fullPath, crlf, 'utf8')
    }
    fs.writeFileSync(
      registryOutPath,
      fs.readFileSync(registryOutPath, 'utf8').replace(/\n/g, '\r\n'),
      'utf8'
    )

    expect(() =>
      generateNshIcons({ check: true, iconsOutDir, registryOutPath, iconNames })
    ).not.toThrow()

    // Actual content drift must still fail --check.
    fs.writeFileSync(path.join(iconsOutDir, 'check.svg'), '<svg>drifted</svg>\r\n', 'utf8')
    expect(() =>
      generateNshIcons({ check: true, iconsOutDir, registryOutPath, iconNames })
    ).toThrow(/Out-of-date SVG: check\.svg/)
  })
})

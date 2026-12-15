import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, it, vi } from 'vitest'

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../../..')
const registryPath = path.join(repoRoot, 'resources', 'acp-registry', 'registry.json')
const iconPath = path.join(repoRoot, 'resources', 'acp-registry', 'icons', 'agoragentic-acp.svg')
const { existsSync, readFileSync } = await vi.importActual<typeof import('node:fs')>('node:fs')

const collectPackages = (value: unknown, packages: string[]) => {
  if (!value || typeof value !== 'object') {
    return
  }

  if (Array.isArray(value)) {
    value.forEach((item) => collectPackages(item, packages))
    return
  }

  for (const [key, child] of Object.entries(value)) {
    if (key === 'package' && typeof child === 'string') {
      packages.push(child)
    }
    collectPackages(child, packages)
  }
}

describe('bundled ACP registry', () => {
  it('omits the withdrawn agoragentic launcher and its install package', () => {
    const manifest = JSON.parse(readFileSync(registryPath, 'utf-8')) as {
      agents?: Array<{ id?: string }>
    }
    const agents = manifest.agents ?? []
    const packages: string[] = []
    collectPackages(manifest, packages)

    expect(agents.map((agent) => agent.id)).not.toContain('agoragentic-acp')
    expect(packages.some((pkg) => pkg.startsWith('agoragentic-mcp@'))).toBe(false)
    expect(existsSync(iconPath)).toBe(false)
  })
})

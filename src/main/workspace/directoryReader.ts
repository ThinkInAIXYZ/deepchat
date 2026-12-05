import fs from 'fs/promises'
import path from 'path'
import type { WorkspaceFileNode } from '@shared/types/workspace'

const IGNORED_PATTERNS = [
  'node_modules',
  '.git',
  '.DS_Store',
  'dist',
  'build',
  '__pycache__',
  '.venv',
  'venv',
  '.idea',
  '.vscode',
  '.cache',
  'coverage',
  '.next',
  '.nuxt',
  'out',
  '.turbo'
]

export async function readDirectoryShallow(dirPath: string): Promise<WorkspaceFileNode[]> {
  try {
    const entries = await fs.readdir(dirPath, { withFileTypes: true })
    const nodes: WorkspaceFileNode[] = []

    for (const entry of entries) {
      if (IGNORED_PATTERNS.includes(entry.name)) {
        continue
      }

      if (entry.name.startsWith('.')) {
        continue
      }

      const fullPath = path.join(dirPath, entry.name)
      const node: WorkspaceFileNode = {
        name: entry.name,
        path: fullPath,
        isDirectory: entry.isDirectory()
      }

      if (entry.isDirectory()) {
        node.expanded = false
      }

      nodes.push(node)
    }

    return nodes.sort((a, b) => {
      if (a.isDirectory !== b.isDirectory) {
        return a.isDirectory ? -1 : 1
      }
      return a.name.localeCompare(b.name)
    })
  } catch (error) {
    console.error(`[Workspace] Failed to read directory ${dirPath}:`, error)
    return []
  }
}

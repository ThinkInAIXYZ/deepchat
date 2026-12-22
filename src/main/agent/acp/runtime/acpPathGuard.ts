import * as fs from 'fs/promises'
import * as path from 'path'
import { RequestError } from '@agentclientprotocol/sdk'

export class AcpPathGuard {
  constructor(private readonly workspaceRoot: string | null) {}

  async resolveReadPath(filePath: string): Promise<string> {
    const resolved = path.resolve(filePath)
    await this.assertInsideWorkspace(resolved, filePath)
    const target = await fs.realpath(resolved)
    await this.assertInsideWorkspace(target, filePath, true)
    return target
  }

  async resolveWritePath(filePath: string): Promise<string> {
    const resolved = path.resolve(filePath)
    await this.assertInsideWorkspace(resolved, filePath)

    // A dangling link exists even when realpath reports ENOENT. Only append
    // components that lstat confirmed are absent to a verified real ancestor.
    let ancestor = resolved
    while (true) {
      try {
        await fs.lstat(ancestor)
        break
      } catch (error) {
        const parent = path.dirname(ancestor)
        if ((error as NodeJS.ErrnoException).code !== 'ENOENT' || parent === ancestor) throw error
        ancestor = parent
      }
    }
    const realAncestor = await fs.realpath(ancestor)
    await this.assertInsideWorkspace(realAncestor, filePath, true)
    return path.join(realAncestor, path.relative(ancestor, resolved))
  }

  private async assertInsideWorkspace(
    targetPath: string,
    originalPath: string,
    useRealWorkspaceRoot = false
  ): Promise<void> {
    if (!this.workspaceRoot) return

    const workspaceRoot = useRealWorkspaceRoot
      ? await fs.realpath(this.workspaceRoot)
      : path.resolve(this.workspaceRoot)
    const relative = path.relative(workspaceRoot, path.resolve(targetPath))
    if (relative.startsWith('..') || path.isAbsolute(relative)) {
      throw RequestError.invalidParams(
        { path: originalPath },
        `Path escapes workspace: ${originalPath}`
      )
    }
  }
}

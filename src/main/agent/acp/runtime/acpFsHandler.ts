import * as fs from 'fs/promises'
import * as path from 'path'
import { RequestError } from '@agentclientprotocol/sdk'
import type * as schema from '@agentclientprotocol/sdk'
import { buildBinaryReadGuidance, shouldRejectAcpTextRead } from '@/lib/binaryReadGuard'
import { AcpPathGuard } from './acpPathGuard'

export interface FsHandlerOptions {
  workspaceRoot: string | null
  maxReadSize?: number
  onFileChange?: (filePath: string) => void
}

export class AcpFsHandler {
  private readonly workspaceRoot: string | null
  private readonly maxReadSize: number
  private readonly onFileChange?: (filePath: string) => void
  private readonly pathGuard: AcpPathGuard

  constructor(options: FsHandlerOptions) {
    this.workspaceRoot = options.workspaceRoot ? path.resolve(options.workspaceRoot) : null
    this.maxReadSize = options.maxReadSize ?? 10 * 1024 * 1024
    this.onFileChange = options.onFileChange
    this.pathGuard = new AcpPathGuard(this.workspaceRoot)
  }

  private async validatePath(filePath: string, mode: 'read' | 'write'): Promise<string> {
    if (mode === 'read') {
      return this.pathGuard.resolveReadPath(filePath)
    }
    return this.pathGuard.resolveWritePath(filePath)
  }

  async readTextFile(params: schema.ReadTextFileRequest): Promise<schema.ReadTextFileResponse> {
    try {
      const filePath = await this.validatePath(params.path, 'read')
      const stat = await fs.stat(filePath)
      if (stat.size > this.maxReadSize) {
        throw RequestError.invalidParams(
          { path: params.path, size: stat.size },
          `File too large: ${stat.size} bytes exceeds limit of ${this.maxReadSize}`
        )
      }

      const { reject, mimeType } = await shouldRejectAcpTextRead(filePath)
      if (reject) {
        throw RequestError.invalidParams(
          { path: params.path, mimeType },
          buildBinaryReadGuidance(filePath, mimeType, 'acp')
        )
      }

      const content = await fs.readFile(filePath, 'utf-8')
      const lines = content.split('\n')

      const startLine = params.line ?? 1
      const limit = params.limit ?? lines.length

      const startIndex = Math.max(0, startLine - 1)
      const endIndex = startIndex + limit
      const selectedLines = lines.slice(startIndex, endIndex)

      return { content: selectedLines.join('\n') }
    } catch (error) {
      if (error instanceof RequestError) {
        throw error
      }
      if ((error as NodeJS.ErrnoException).code === 'ENOENT') {
        throw RequestError.resourceNotFound(params.path)
      }
      if ((error as NodeJS.ErrnoException).code === 'EACCES') {
        throw RequestError.invalidParams({ path: params.path }, `Permission denied: ${params.path}`)
      }
      throw error
    }
  }

  async writeTextFile(params: schema.WriteTextFileRequest): Promise<schema.WriteTextFileResponse> {
    try {
      const filePath = await this.validatePath(params.path, 'write')
      const dir = path.dirname(filePath)
      await fs.mkdir(dir, { recursive: true })

      const { O_WRONLY, O_CREAT, O_TRUNC, O_NOFOLLOW } = fs.constants
      const file = await fs.open(filePath, O_WRONLY | O_CREAT | O_TRUNC | (O_NOFOLLOW ?? 0))
      try {
        await file.writeFile(params.content, 'utf-8')
      } finally {
        await file.close()
      }

      if (this.onFileChange) {
        this.onFileChange(filePath)
      }

      return {}
    } catch (error) {
      if (error instanceof RequestError) {
        throw error
      }
      if ((error as NodeJS.ErrnoException).code === 'EACCES') {
        throw RequestError.invalidParams({ path: params.path }, `Permission denied: ${params.path}`)
      }
      throw error
    }
  }
}

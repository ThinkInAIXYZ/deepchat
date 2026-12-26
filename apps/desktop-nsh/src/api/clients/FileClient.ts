import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as routes from '@shared/contracts/routes/file.routes'
import { getDeepchatBridge } from './core'
import { formatRuntimePathForInput, getRuntimePathForFile, toRuntimeRelativePath } from './runtime'

export function createFileClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getMimeType(path: string) {
    const result = await bridge.invoke(routes.fileGetMimeTypeRoute.name, { path })
    return result.mimeType
  }

  async function prepareFile(path: string, mimeType?: string) {
    const result = await bridge.invoke(routes.filePrepareFileRoute.name, { path, mimeType })
    return result.file
  }

  async function prepareDirectory(path: string) {
    const result = await bridge.invoke(routes.filePrepareDirectoryRoute.name, { path })
    return result.file
  }

  async function readFile(path: string) {
    const result = await bridge.invoke(routes.fileReadFileRoute.name, { path })
    return result.content
  }

  async function isDirectory(path: string) {
    const result = await bridge.invoke(routes.fileIsDirectoryRoute.name, { path })
    return result.isDirectory
  }

  async function writeImageBase64(file: { name: string; content: string }) {
    const result = await bridge.invoke(routes.fileWriteImageBase64Route.name, file)
    return result.path
  }

  async function writeTempBase64(file: { name: string; contentBase64: string }) {
    const result = await bridge.invoke(routes.fileWriteTempBase64Route.name, file)
    return result.path
  }

  async function saveImage(file: { source: string; mimeType?: string; suggestedName?: string }) {
    return await bridge.invoke(routes.fileSaveImageRoute.name, file)
  }

  async function copyImage(file: { source: string; mimeType?: string; suggestedName?: string }) {
    return await bridge.invoke(routes.fileCopyImageRoute.name, file)
  }

  function getPathForFile(file: File): string {
    return getRuntimePathForFile(file)
  }

  function toRelativePath(filePath: string, baseDir?: string): string {
    return toRuntimeRelativePath(filePath, baseDir)
  }

  function formatPathForInput(filePath: string): string {
    return formatRuntimePathForInput(filePath)
  }

  return {
    getMimeType,
    prepareFile,
    prepareDirectory,
    readFile,
    isDirectory,
    writeImageBase64,
    writeTempBase64,
    saveImage,
    copyImage,
    getPathForFile,
    toRelativePath,
    formatPathForInput
  }
}

export type FileClient = ReturnType<typeof createFileClient>

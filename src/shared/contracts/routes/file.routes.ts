import { defineRouteContract, type } from '../common'
import type { PreparedMessageFile } from '../domainSchemas'

type FileImageActionInput = {
  source: string
  mimeType?: string
  suggestedName?: string
}

export const fileGetMimeTypeRoute = defineRouteContract({
  name: 'file.getMimeType',
  input: type<{ path: string }>(),
  output: type<{ mimeType: string }>()
})

export const filePrepareFileRoute = defineRouteContract({
  name: 'file.prepareFile',
  input: type<{ path: string; mimeType?: string }>(),
  output: type<{ file: PreparedMessageFile }>()
})

export const filePrepareDirectoryRoute = defineRouteContract({
  name: 'file.prepareDirectory',
  input: type<{ path: string }>(),
  output: type<{ file: PreparedMessageFile }>()
})

export const fileReadFileRoute = defineRouteContract({
  name: 'file.readFile',
  input: type<{ path: string }>(),
  output: type<{ content: string }>()
})

export const fileIsDirectoryRoute = defineRouteContract({
  name: 'file.isDirectory',
  input: type<{ path: string }>(),
  output: type<{ isDirectory: boolean }>()
})

export const fileWriteImageBase64Route = defineRouteContract({
  name: 'file.writeImageBase64',
  input: type<{ name: string; content: string }>(),
  output: type<{ path: string }>()
})

export const fileWriteTempBase64Route = defineRouteContract({
  name: 'file.writeTempBase64',
  input: type<{ name: string; contentBase64: string }>(),
  output: type<{ path: string }>()
})

export const fileSaveImageRoute = defineRouteContract({
  name: 'file.saveImage',
  input: type<FileImageActionInput>(),
  output: type<{ canceled: boolean; path?: string }>()
})

export const fileCopyImageRoute = defineRouteContract({
  name: 'file.copyImage',
  input: type<FileImageActionInput>(),
  output: type<{ copied: boolean }>()
})

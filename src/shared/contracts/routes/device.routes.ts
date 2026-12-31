import { defineRouteContract, type } from '../common'
import type { DeviceInfo } from '../domainSchemas'

export const deviceGetAppVersionRoute = defineRouteContract({
  name: 'device.getAppVersion',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ version: string }>()
})

export const deviceGetInfoRoute = defineRouteContract({
  name: 'device.getInfo',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ info: DeviceInfo }>()
})

export const deviceSelectDirectoryRoute = defineRouteContract({
  name: 'device.selectDirectory',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ canceled: boolean; filePaths: string[] }>()
})

export const deviceSelectFilesRoute = defineRouteContract({
  name: 'device.selectFiles',
  acceptsEmptyInput: true,
  input: type<{ filters?: Array<{ name: string; extensions: string[] }>; multiple?: boolean }>(),
  output: type<{ canceled: boolean; filePaths: string[] }>()
})

export const deviceRestartAppRoute = defineRouteContract({
  name: 'device.restartApp',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ restarted: boolean }>()
})

export const deviceResetDataByTypeRoute = defineRouteContract({
  name: 'device.resetDataByType',
  input: type<{ resetType: 'chat' | 'knowledge' | 'config' | 'all' }>(),
  output: type<{ reset: boolean }>()
})

export const deviceSanitizeSvgRoute = defineRouteContract({
  name: 'device.sanitizeSvg',
  input: type<{ svgContent: string }>(),
  output: type<{ content: string | null }>()
})

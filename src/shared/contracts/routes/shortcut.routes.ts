import { defineRouteContract, type } from '../common'

export const shortcutRegisterRoute = defineRouteContract({
  name: 'shortcut.register',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ registered: true }>()
})

export const shortcutUnregisterRoute = defineRouteContract({
  name: 'shortcut.unregister',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ unregistered: true }>()
})

export const shortcutDestroyRoute = defineRouteContract({
  name: 'shortcut.destroy',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ destroyed: true }>()
})

import {
  type StartupBootstrapShell,
  type StartupBootstrapShellInput,
  defineRouteContract,
  type
} from '../common'

export const startupGetBootstrapRoute = defineRouteContract({
  name: 'startup.getBootstrap',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ bootstrap: StartupBootstrapShell }>()
})

import type { DeepchatRouteName } from '@shared/contracts/routes'
import type { LocalControlScope } from '@shared/contracts/localControl'
import type { z } from 'zod'

export type RendererRouteCaller = Readonly<{
  kind: 'renderer'
  webContentsId: number
  windowId: number | null
}>

export type NshRouteCaller = Readonly<{
  kind: 'nsh'
  clientId: string
  webContentsId: number
  windowId: number | null
}>

export type UiRouteCaller = RendererRouteCaller | NshRouteCaller

export type HumanCliRouteCaller = Readonly<{
  kind: 'cli'
  principal: 'human'
  connectionId: string
  scopes: readonly LocalControlScope[]
}>

export type AgentCliRouteCaller = Readonly<{
  kind: 'cli'
  principal: 'agent'
  connectionId: string
  tokenId: string
  scopes: readonly LocalControlScope[]
  conversationId: string
  expiresAt: number
}>

export type CliRouteCaller = HumanCliRouteCaller | AgentCliRouteCaller

export type InternalRouteCaller = Readonly<{
  kind: 'internal'
  component: 'scheduler' | 'migration' | 'agent-cli'
}>

export type RouteCaller =
  | RendererRouteCaller
  | NshRouteCaller
  | CliRouteCaller
  | InternalRouteCaller

export type RouteContext = Readonly<{
  caller: RouteCaller
}>

export function createRendererRouteCaller(
  webContentsId: number,
  windowId: number | null
): RendererRouteCaller {
  return {
    kind: 'renderer',
    webContentsId,
    windowId
  }
}

export function createRendererRouteContext(
  webContentsId: number,
  windowId: number | null
): RouteContext {
  return {
    caller: createRendererRouteCaller(webContentsId, windowId)
  }
}

export function createNshRouteCaller(
  clientId: string,
  webContentsId: number,
  windowId: number | null
): NshRouteCaller {
  return {
    kind: 'nsh',
    clientId,
    webContentsId,
    windowId
  }
}

export function createNshRouteContext(
  clientId: string,
  webContentsId: number,
  windowId: number | null
): RouteContext {
  return {
    caller: createNshRouteCaller(clientId, webContentsId, windowId)
  }
}

export function isUiRouteCaller(caller: RouteCaller): caller is UiRouteCaller {
  return caller.kind === 'renderer' || caller.kind === 'nsh'
}

export function requireRendererCaller(context: RouteContext): RendererRouteCaller {
  if (context.caller.kind === 'renderer') {
    return context.caller
  }
  if (context.caller.kind === 'nsh') {
    return {
      kind: 'renderer',
      webContentsId: context.caller.webContentsId,
      windowId: context.caller.windowId
    }
  }
  throw new Error('Route requires a renderer caller')
}

export type DeepchatRouteHandler = (rawInput: unknown, context: RouteContext) => Promise<unknown>

export type DeepchatRouteMap = ReadonlyMap<DeepchatRouteName, DeepchatRouteHandler>

export function projectJsonRouteOutput<OutputSchema extends z.ZodType>(
  outputSchema: OutputSchema,
  rawOutput: unknown
): z.output<OutputSchema> {
  const publicOutput = outputSchema.parse(rawOutput)
  const serializedOutput = JSON.stringify(publicOutput)
  if (serializedOutput === undefined) {
    throw new TypeError('Route output cannot be represented as JSON')
  }
  return outputSchema.parse(JSON.parse(serializedOutput))
}

export function routeEntry<OutputSchema extends z.ZodType>(
  contract: { name: DeepchatRouteName; output: OutputSchema },
  handler: (rawInput: unknown, context: RouteContext) => Promise<z.output<NoInfer<OutputSchema>>>
): readonly [DeepchatRouteName, DeepchatRouteHandler] {
  return [contract.name, handler]
}

export function createRouteMap(
  entries: ReadonlyArray<readonly [DeepchatRouteName, DeepchatRouteHandler]>
): DeepchatRouteMap {
  const routes = new Map<DeepchatRouteName, DeepchatRouteHandler>()
  for (const [routeName, handler] of entries) {
    const previousSize = routes.size
    routes.set(routeName, handler)
    if (routes.size === previousSize) {
      throw new Error(`Duplicate deepchat route: ${routeName}`)
    }
  }
  return routes
}

export function createRouteRegistry(routeMaps: readonly DeepchatRouteMap[]): DeepchatRouteMap {
  const routes = new Map<DeepchatRouteName, DeepchatRouteHandler>()
  for (const routeMap of routeMaps) {
    for (const [routeName, handler] of routeMap) {
      if (routes.has(routeName)) {
        throw new Error(`Duplicate deepchat route: ${routeName}`)
      }
      routes.set(routeName, handler)
    }
  }
  return routes
}

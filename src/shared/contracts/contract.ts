declare const TYPE_MARKER: unique symbol

export type TypeMarker<T> = { readonly [TYPE_MARKER]?: T }

export function type<T>(): TypeMarker<T> {
  return undefined as unknown as TypeMarker<T>
}

export interface RouteContract<Name extends string = string, Input = unknown, Output = unknown> {
  readonly name: Name
  readonly acceptsEmptyInput?: boolean
  readonly _types?: {
    readonly input: Input
    readonly output: Output
  }
}

export interface EventContract<Name extends string = string, Payload = unknown> {
  readonly name: Name
  readonly transform?: (raw: unknown) => Payload
  readonly _types?: {
    readonly payload: Payload
  }
}

export type RouteContractInput<T> =
  T extends RouteContract<string, infer Input, unknown> ? Input : never

export type RouteContractOutput<T> =
  T extends RouteContract<string, unknown, infer Output> ? Output : never

export type EventContractPayload<T> =
  T extends EventContract<string, infer Payload> ? Payload : never

export function defineRouteContract<
  const Name extends string,
  Input = Record<string, never>,
  Output = unknown
>(contract: {
  readonly name: Name
  readonly acceptsEmptyInput?: boolean
  readonly input?: TypeMarker<Input>
  readonly output?: TypeMarker<Output>
}): RouteContract<Name, Input, Output> {
  return contract.acceptsEmptyInput
    ? { name: contract.name, acceptsEmptyInput: true }
    : { name: contract.name }
}

export function defineEventContract<const Name extends string, Payload = unknown>(contract: {
  readonly name: Name
  readonly payload?: TypeMarker<Payload>
  readonly transform?: (raw: unknown) => Payload
}): EventContract<Name, Payload> {
  return contract.transform
    ? { name: contract.name, transform: contract.transform }
    : { name: contract.name }
}

// Ambient minimal non-DOM shims for typed bridge clients under NSH ES2023 lib.
interface File {
  readonly name: string
  readonly size: number
  readonly type: string
  readonly path?: string
}

interface Window {
  deepchat?: import('../../../../src/shared/contracts/bridge').DeepchatBridge
  api?: Record<string, unknown>
}

declare const window: Window | undefined

import type { DeepchatBridge } from '@shared/contracts/bridge'
import type {
  DeepchatRouteInput,
  DeepchatRouteName,
  DeepchatRouteOutput
} from '@shared/contracts/routes'

let activeDeepchatBridge: DeepchatBridge | null = null

export function setDeepchatBridge(bridge: DeepchatBridge | null): void {
  activeDeepchatBridge = bridge
}

export function getDeepchatBridge(): DeepchatBridge {
  if (activeDeepchatBridge) {
    return activeDeepchatBridge
  }
  if (typeof window !== 'undefined' && window.deepchat) {
    return window.deepchat
  }

  throw new Error('DeepchatBridge is not available')
}

export async function invokeDeepchatRoute<T extends DeepchatRouteName>(
  routeName: T,
  input: DeepchatRouteInput<T>
): Promise<DeepchatRouteOutput<T>> {
  return await getDeepchatBridge().invoke(routeName, input)
}

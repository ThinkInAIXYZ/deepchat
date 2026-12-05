import type { DeepchatBridge } from '@shared/contracts/bridge'
import type { RendererPerformanceRecord } from '@shared/contracts/routes'
import * as routes from '@shared/contracts/routes/performance.routes'
import { getDeepchatBridge } from './core'

export function createPerformanceClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function recordRenderer(record: RendererPerformanceRecord): Promise<boolean> {
    const result = await bridge.invoke(routes.performanceRecordRendererRoute.name, record)
    return result.accepted
  }

  return {
    recordRenderer
  }
}

export type PerformanceClient = ReturnType<typeof createPerformanceClient>

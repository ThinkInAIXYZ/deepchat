import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const registryMock = vi.hoisted(() => ({
  record: vi.fn(),
  clear: vi.fn(),
  reapStaleOnce: vi.fn().mockResolvedValue(null)
}))

vi.mock('@/agent/shared/process/childProcessRegistry', () => ({
  childProcessRegistry: registryMock
}))

import { runBackgroundExecUtilityHostIfRequested } from '@/agent/shared/process/backgroundExecUtilityHost'
import type { BackgroundExecRpcRequest } from '@/agent/shared/process/backgroundExecSessionManager'

describe('backgroundExecUtilityHost', () => {
  const request: BackgroundExecRpcRequest = {
    type: 'background-exec:request',
    id: 'rpc-1',
    method: 'list',
    args: ['conversation-1']
  }

  beforeEach(() => {
    registryMock.record.mockReset()
    registryMock.clear.mockReset()
    registryMock.reapStaleOnce.mockReset().mockResolvedValue(null)
  })

  afterEach(() => {
    vi.useRealTimers()
    delete process.env.DEEPCHAT_EXEC_UTILITY_HOST
    delete (process as NodeJS.Process & { parentPort?: unknown }).parentPort
  })

  it('waits for orphan recovery before handling RPC requests', async () => {
    vi.useFakeTimers()
    let finishRecovery!: () => void
    registryMock.reapStaleOnce.mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          finishRecovery = resolve
        })
    )
    process.env.DEEPCHAT_EXEC_UTILITY_HOST = '1'
    const parentPort = { postMessage: vi.fn(), on: vi.fn(), start: vi.fn() }
    Object.defineProperty(process, 'parentPort', { configurable: true, value: parentPort })

    runBackgroundExecUtilityHostIfRequested()
    const onMessage = parentPort.on.mock.calls[0][1]
    onMessage({ data: request })
    await vi.advanceTimersByTimeAsync(0)
    expect(parentPort.postMessage).not.toHaveBeenCalled()
    finishRecovery()
    await vi.advanceTimersByTimeAsync(0)
    expect(parentPort.postMessage).toHaveBeenCalledWith(
      expect.objectContaining({ id: 'rpc-1', ok: true })
    )
  })
})

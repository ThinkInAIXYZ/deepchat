import { describe, expect, it, vi } from 'vitest'
import { AcpRuntimeOwner } from '@/agent/acp/client/acpRuntimeOwner'
import type { AcpClientRuntime } from '@/agent/acp/client'

function createRuntime(calls: string[]): AcpClientRuntime {
  return {
    sessionManager: {
      clearSessionsByAgent: vi.fn(async (agentId: string) => {
        calls.push(`sessions.clear.${agentId}`)
      }),
      clearAllSessions: vi.fn(async () => {
        calls.push('sessions.clearAll')
      })
    },
    processManager: {
      release: vi.fn(async (agentId: string) => {
        calls.push(`process.release.${agentId}`)
      }),
      shutdown: vi.fn(async () => {
        calls.push('process.shutdown')
      })
    }
  } as unknown as AcpClientRuntime
}

describe('AcpRuntimeOwner', () => {
  it('closes direct instances before shared sessions and processes during global shutdown', async () => {
    const calls: string[] = []
    const owner = new AcpRuntimeOwner(() => createRuntime(calls))
    owner.getOrCreate()
    owner.registerDirectRuntime({
      closeAll: vi.fn(async () => {
        calls.push('direct.closeAll')
      }),
      closeByAgent: vi.fn()
    })

    await owner.shutdown()

    expect(calls).toEqual(['direct.closeAll', 'sessions.clearAll', 'process.shutdown'])
    expect(owner.peek()).toBeUndefined()
  })
})

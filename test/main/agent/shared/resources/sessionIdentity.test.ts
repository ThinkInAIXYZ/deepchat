import { SessionSettingsStore } from '@/session/data/settings'
import { describe, expect, it, vi } from 'vitest'
import { SessionResourcesRegistry as DeepChatAgentRuntime } from '@/agent/shared/resources/resourceRegistry'
import { toAppSessionId } from '@/agent/shared/agentSessionIds'
import {
  SessionIdentityService,
  type SessionIdentityServiceDependencies
} from '@/agent/shared/resources/sessionIdentity'

const SESSION_ID = 'session'

function createHarness(row?: { agent_id?: string; session_kind?: string }) {
  const runtime = new DeepChatAgentRuntime()
  const get = vi.fn(() => row)
  const deps = {
    registry: runtime,
    sessions: new SessionSettingsStore({ newSessionsTable: { get } } as never, {} as never)
  } as unknown as SessionIdentityServiceDependencies

  return { get, identity: new SessionIdentityService(deps), runtime }
}

describe('SessionIdentityService', () => {
  it('caches the persisted agent id back onto a hydrated instance', () => {
    const { get, identity, runtime } = createHarness({ agent_id: ' persisted ' })
    const instance = runtime.getOrHydrate(toAppSessionId(SESSION_ID))

    expect(identity.getAgentId(SESSION_ID)).toBe('persisted')
    expect(instance.getAgentId()).toBe('persisted')

    get.mockClear()
    expect(identity.getAgentId(SESSION_ID)).toBe('persisted')
    expect(get).not.toHaveBeenCalled()
  })

  it('reads the persisted Session kind without hydrating runtime state', () => {
    const subagent = createHarness({ session_kind: 'subagent' })
    expect(subagent.identity.getSessionKind(SESSION_ID)).toBe('subagent')
    expect(subagent.runtime.getHydrated(toAppSessionId(SESSION_ID))).toBeUndefined()

    expect(createHarness(undefined).identity.getSessionKind(SESSION_ID)).toBeNull()
  })
})

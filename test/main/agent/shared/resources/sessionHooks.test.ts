import type { HookEvent } from '@/hook/events'
import type { HookObserver } from '@/hook/observer'
import { RuntimeHookSink } from '@/agent/shared/resources/sessionHooks'
import type { DeepChatSessionState } from '@shared/types/agent-interface'
import { afterEach, describe, expect, it, vi } from 'vitest'

const STATE: DeepChatSessionState = {
  status: 'idle',
  providerId: 'openai',
  modelId: 'gpt-5',
  permissionMode: 'full_access'
}

function createHarness(observed = true) {
  const events: HookEvent[] = []
  const observer: HookObserver = {
    isObserved: vi.fn(() => observed),
    notify: vi.fn((event: HookEvent) => events.push(event))
  }
  const getAgentId = vi.fn().mockReturnValue('agent-id')
  const resolveProjectDir = vi.fn().mockReturnValue('/workspace')
  const onSessionCompleted = vi.fn()
  const sink = new RuntimeHookSink({
    observer,
    onSessionCompleted,
    identity: { getAgentId },
    sessionSettings: { resolveProjectDir }
  })
  return { events, getAgentId, observer, onSessionCompleted, resolveProjectDir, sink }
}

describe('RuntimeHookSink scope', () => {
  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('isolates an observer failure from the caller', () => {
    const { observer, sink } = createHarness()
    const warning = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    vi.mocked(observer.notify).mockImplementationOnce(() => {
      throw new Error('observer failed')
    })

    expect(() => sink.scope({ sessionId: 'session' }).emit({ event: 'SessionStart' })).not.toThrow()
    expect(warning).toHaveBeenCalledWith(
      '[DeepChatAgent] Failed to dispatch SessionStart hook:',
      expect.objectContaining({ message: 'observer failed' })
    )
  })
})

describe('RuntimeHookSink terminal projection', () => {
  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('maps abort and error fallbacks while ignoring paused results', () => {
    const { events, sink } = createHarness()

    sink.observeTerminal('session', STATE, { status: 'paused' })
    sink.observeTerminal('session', STATE, { status: 'aborted' })
    sink.observeTerminal('session', STATE, {
      status: 'error',
      terminalError: 'provider failed'
    })

    expect(
      events.map((event) => ({
        event: event.event,
        stop: 'stop' in event ? event.stop : undefined,
        error: 'error' in event ? event.error : undefined
      }))
    ).toEqual([
      { event: 'Stop', stop: { reason: 'user_stop', userStop: true }, error: undefined },
      { event: 'SessionEnd', stop: undefined, error: null },
      { event: 'Stop', stop: { reason: 'error', userStop: false }, error: undefined },
      { event: 'SessionEnd', stop: undefined, error: { message: 'provider failed' } }
    ])
  })
})

describe('RuntimeHookSink tool observer', () => {
  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('completes loop tool notifications with the bound session envelope', () => {
    const { events, sink } = createHarness()
    const observer = sink
      .scope({ sessionId: 'session', messageId: 'message', providerId: 'openai' })
      .toolObserver()

    observer.notify({
      event: 'PostToolUseFailure',
      tool: { callId: 'call-1', name: 'write_file', error: 'denied' }
    })
    observer.notify({
      event: 'PermissionRequest',
      tool: { callId: 'call-2', name: 'write_file' },
      permission: { permissionType: 'write' }
    })

    expect(events).toEqual([
      {
        event: 'PostToolUseFailure',
        tool: { callId: 'call-1', name: 'write_file', error: 'denied' },
        session: expect.objectContaining({ sessionId: 'session', messageId: 'message' })
      },
      {
        event: 'PermissionRequest',
        tool: { callId: 'call-2', name: 'write_file' },
        permission: { permissionType: 'write' },
        session: expect.objectContaining({ sessionId: 'session', messageId: 'message' })
      }
    ])
  })
})

import { createBridge } from '../../../src/preload/createBridge'
import { DEEPCHAT_EVENT_CHANNEL } from '@shared/contracts/channels'
import { afterEach } from 'vitest'

afterEach(() => {
  vi.restoreAllMocks()
})

describe('createBridge', () => {
  it('shares a single IPC listener across multiple typed event subscriptions', () => {
    let registeredListener: ((event: unknown, payload: unknown) => void) | undefined

    const ipcRenderer = {
      invoke: vi.fn(),
      on: vi.fn((_channel: string, listener: (event: unknown, payload: unknown) => void) => {
        registeredListener = listener
      }),
      removeListener: vi.fn()
    }

    const bridge = createBridge(ipcRenderer)
    const firstListener = vi.fn()
    const secondListener = vi.fn()

    const unsubscribeFirst = bridge.on('settings.changed', firstListener)
    const unsubscribeSecond = bridge.on('settings.changed', secondListener)

    expect(ipcRenderer.on).toHaveBeenCalledTimes(1)

    registeredListener?.(
      {},
      {
        name: 'settings.changed',
        payload: {
          changedKeys: ['fontSizeLevel'],
          version: 1,
          values: {
            fontSizeLevel: 3
          }
        }
      }
    )

    expect(firstListener).toHaveBeenCalledTimes(1)
    expect(secondListener).toHaveBeenCalledTimes(1)

    unsubscribeFirst()
    expect(ipcRenderer.removeListener).not.toHaveBeenCalled()

    unsubscribeSecond()
    expect(ipcRenderer.removeListener).toHaveBeenCalledTimes(1)
    expect(ipcRenderer.removeListener).toHaveBeenCalledWith(
      DEEPCHAT_EVENT_CHANNEL,
      expect.any(Function)
    )
  })

  it('drops invalid event payloads without throwing from the shared dispatcher', () => {
    let registeredListener: ((event: unknown, payload: unknown) => void) | undefined
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    const ipcRenderer = {
      invoke: vi.fn(),
      on: vi.fn((_channel: string, listener: (event: unknown, payload: unknown) => void) => {
        registeredListener = listener
      }),
      removeListener: vi.fn()
    }
    const bridge = createBridge(ipcRenderer)
    const listener = vi.fn()
    bridge.on('sessions.compaction.changed', listener)

    expect(() =>
      registeredListener?.(
        {},
        {
          name: 'sessions.compaction.changed',
          payload: {
            sessionId: 'session-1',
            status: 'compacted',
            cursorOrderSeq: 2,
            summaryUpdatedAt: null,
            boundaryReason: null,
            emitSeq: 0,
            latestAnchorEntryId: null
          }
        }
      )
    ).not.toThrow()
    expect(listener).not.toHaveBeenCalled()
    expect(consoleErrorSpy).toHaveBeenCalledWith(
      '[DeepchatBridge] Invalid event payload for sessions.compaction.changed:',
      expect.any(Error)
    )
  })
})

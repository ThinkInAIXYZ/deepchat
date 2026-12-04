import { afterEach, describe, expect, it, vi } from 'vitest'
import { EpisodeRegistry } from '@shared/notifications'
import { FakeNotificationTime } from '../../helpers/fakeNotificationTime'

afterEach(() => {
  vi.restoreAllMocks()
})

describe('EpisodeRegistry', () => {
  it('rejects an invalid quiet TTL without cancelling the current episode deadline', () => {
    const time = new FakeNotificationTime()
    const registry = new EpisodeRegistry(time, time)

    registry.occur('mcp.connection:server-a', 1_000)
    time.advanceBy(400)
    expect(() => registry.occur('mcp.connection:server-a', 0)).toThrow('positive finite')

    time.advanceBy(600)
    expect(registry.isActive('mcp.connection:server-a')).toBe(false)
  })

  it('preserves an episode quiet TTL when a repeated occurrence omits it', () => {
    const time = new FakeNotificationTime()
    const registry = new EpisodeRegistry(time, time)

    registry.occur('mcp.connection:server-a', 1_000)
    time.advanceBy(400)
    registry.occur('mcp.connection:server-a')
    time.advanceBy(999)
    expect(registry.isActive('mcp.connection:server-a')).toBe(true)

    time.advanceBy(1)
    expect(registry.isActive('mcp.connection:server-a')).toBe(false)
  })
})

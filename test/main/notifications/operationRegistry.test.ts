import { afterEach, describe, expect, it, vi } from 'vitest'
import { OperationRegistry } from '@shared/notifications'
import { FakeNotificationTime } from '../../helpers/fakeNotificationTime'

afterEach(() => {
  vi.restoreAllMocks()
})

describe('OperationRegistry', () => {
  it('rejects invalid progress and duplicate active IDs', () => {
    const time = new FakeNotificationTime()
    const registry = new OperationRegistry(time)
    registry.create('download:model-a', { process: 'main' })

    expect(() => registry.create('download:model-a', { process: 'main' })).toThrow('already exists')
    expect(() => registry.reportProgress('download:model-a', 0.5)).toThrow('cannot report progress')

    registry.start('download:model-a')
    expect(() => registry.reportProgress('download:model-a', 1.1)).toThrow('between 0 and 1')
    registry.reportProgress('download:model-a', 0.8)
    expect(() => registry.reportProgress('download:model-a', 0.7)).toThrow(
      'must not move backwards'
    )
  })

  it('requires work to start before success or failure but permits early cancellation', () => {
    const time = new FakeNotificationTime()
    const registry = new OperationRegistry(time)

    registry.create('save:agent-a', { process: 'renderer', rendererId: ' settings ' })
    expect(registry.get('save:agent-a')?.owner).toEqual({
      process: 'renderer',
      rendererId: 'settings'
    })
    expect(() => registry.succeed('save:agent-a')).toThrow('cannot settle from created')
    expect(() => registry.fail('save:agent-a', 'save.failed')).toThrow('cannot settle from created')
    expect(registry.cancel('save:agent-a').status).toBe('cancelled')
  })

  it('isolates listener failures from operation state transitions', () => {
    const time = new FakeNotificationTime()
    const registry = new OperationRegistry(time)
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    const healthyListener = vi.fn()
    registry.subscribe(() => {
      throw new Error('listener failed')
    })
    registry.subscribe(healthyListener)

    expect(() => registry.create('save:agent-a', { process: 'main' })).not.toThrow()
    expect(registry.get('save:agent-a')?.status).toBe('created')
    expect(healthyListener).toHaveBeenCalledOnce()
    expect(consoleError).toHaveBeenCalled()
  })
})

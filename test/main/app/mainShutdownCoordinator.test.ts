import { describe, expect, it, vi } from 'vitest'
import { MainShutdownCoordinator } from '@/app/mainShutdownCoordinator'

describe('MainShutdownCoordinator', () => {
  it('runs a terminal action once and keeps ownership after success', async () => {
    let completeAction!: () => void
    const action = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          completeAction = resolve
        })
    )
    const coordinator = new MainShutdownCoordinator(async () => undefined, {
      started: vi.fn(),
      terminal: vi.fn()
    })
    const claim = await coordinator.request('restart')
    const firstRun = claim?.run(action)

    await expect(claim?.run(action)).rejects.toThrow('Main shutdown action claim is not active')
    completeAction()
    await firstRun
    claim?.abandon()

    expect(action).toHaveBeenCalledOnce()
    await expect(coordinator.request('app_quit')).resolves.toBeUndefined()
  })

  it('keeps shutdown ownership usable when the diagnostic clock throws', async () => {
    const actionError = new Error('restart failed')
    const observer = { started: vi.fn(), terminal: vi.fn(), actionFailed: vi.fn() }
    const now = vi.fn(() => {
      throw new Error('clock unavailable')
    })
    const coordinator = new MainShutdownCoordinator(async () => undefined, observer, now)

    const restartClaim = await coordinator.request('restart')
    expect(observer.started).toHaveBeenCalledWith('restart')
    expect(observer.terminal).toHaveBeenCalledWith({ outcome: 'completed' })

    await expect(
      restartClaim?.run(() => {
        throw actionError
      })
    ).rejects.toBe(actionError)
    expect(observer.actionFailed).toHaveBeenCalledWith({ reason: 'restart', error: actionError })
    await expect(coordinator.request('app_quit')).resolves.toBeDefined()
  })
})

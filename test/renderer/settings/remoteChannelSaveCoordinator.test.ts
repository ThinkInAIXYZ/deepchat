import { describe, expect, it, vi } from 'vitest'
import { RemoteChannelSaveCoordinator } from '../../../src/renderer/settings/lib/remoteChannelSaveCoordinator'

describe('RemoteChannelSaveCoordinator', () => {
  it('keeps a failed latest draft retryable', async () => {
    const persist = vi
      .fn()
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValueOnce({ enabled: true })
    const onStarted = vi.fn()
    const onSucceeded = vi.fn()
    const onFailed = vi.fn()
    const coordinator = new RemoteChannelSaveCoordinator({
      readDraft: () => ({ enabled: true }),
      persist,
      commit: vi.fn(() => true),
      onStarted,
      onSucceeded,
      onFailed
    })

    await expect(coordinator.request()).resolves.toBe(false)
    expect(onFailed).toHaveBeenCalledTimes(1)

    await expect(coordinator.request()).resolves.toBe(true)
    expect(onStarted).toHaveBeenCalledTimes(2)
    expect(onSucceeded).toHaveBeenCalledWith({ isCurrentDraftPersisted: true })
  })
})

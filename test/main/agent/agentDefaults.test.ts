import { describe, expect, it, vi } from 'vitest'

import { DeepChatDefaults } from '@/agent/agentDefaults'

const createDefaults = (initialSettings: Record<string, unknown> = {}) => {
  const values = new Map(Object.entries(initialSettings))
  const settings = {
    get: vi.fn((key: string) => values.get(key)),
    set: vi.fn((key: string, value: unknown) => values.set(key, value))
  }
  const publishSettingChanged = vi.fn()
  const defaults = new DeepChatDefaults({
    settings: settings as never,
    publishSettingChanged
  })

  return { defaults, settings, publishSettingChanged }
}

describe('DeepChatDefaults', () => {
  it('updates app settings and publishes the changed setting', () => {
    const { defaults, settings, publishSettingChanged } = createDefaults()

    defaults.setAutoCompactionEnabled(false)
    defaults.setAutoCompactionTriggerThreshold(83)
    defaults.setAutoCompactionRetainRecentPairs(0)

    expect(settings.set).toHaveBeenNthCalledWith(1, 'autoCompactionEnabled', false)
    expect(settings.set).toHaveBeenNthCalledWith(2, 'autoCompactionTriggerThreshold', 85)
    expect(settings.set).toHaveBeenNthCalledWith(3, 'autoCompactionRetainRecentPairs', 1)
    expect(publishSettingChanged).toHaveBeenNthCalledWith(1, 'autoCompactionEnabled', false)
    expect(publishSettingChanged).toHaveBeenNthCalledWith(2, 'autoCompactionTriggerThreshold', 85)
    expect(publishSettingChanged).toHaveBeenNthCalledWith(3, 'autoCompactionRetainRecentPairs', 1)
  })
})

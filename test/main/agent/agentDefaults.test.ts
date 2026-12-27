import { describe, expect, it, vi } from 'vitest'

import { DeepChatDefaults, resolveAutoCompactionTriggerPercent } from '@/agent/agentDefaults'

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
    expect(settings.set).toHaveBeenNthCalledWith(2, 'autoCompactionTriggerThreshold', 83)
    expect(settings.set).toHaveBeenNthCalledWith(3, 'autoCompactionRetainRecentPairs', 1)
    expect(publishSettingChanged).toHaveBeenNthCalledWith(1, 'autoCompactionEnabled', false)
    expect(publishSettingChanged).toHaveBeenNthCalledWith(2, 'autoCompactionTriggerThreshold', 83)
    expect(publishSettingChanged).toHaveBeenNthCalledWith(3, 'autoCompactionRetainRecentPairs', 1)
  })

  it('preserves legal stored percentages and defaults invalid or out-of-range legacy values', () => {
    const legal = createDefaults({ autoCompactionTriggerThreshold: 82.5 })
    expect(legal.defaults.getAutoCompactionTriggerThreshold()).toBe(82.5)
    legal.defaults.setAutoCompactionTriggerThreshold(79)
    expect(legal.settings.set).toHaveBeenLastCalledWith('autoCompactionTriggerThreshold', 79)
    legal.defaults.setAutoCompactionTriggerThreshold(72)
    expect(legal.settings.set).toHaveBeenLastCalledWith('autoCompactionTriggerThreshold', 72)
    legal.defaults.setAutoCompactionTriggerThreshold(95)
    expect(legal.settings.set).toHaveBeenLastCalledWith('autoCompactionTriggerThreshold', 95)

    const invalid = createDefaults({ autoCompactionTriggerThreshold: 4 })
    expect(invalid.defaults.getAutoCompactionTriggerThreshold()).toBe(80)
    invalid.defaults.setAutoCompactionTriggerThreshold(96)
    expect(invalid.settings.set).toHaveBeenLastCalledWith('autoCompactionTriggerThreshold', 80)
  })

  it('separates the system default from legal legacy percentages', () => {
    expect(resolveAutoCompactionTriggerPercent(undefined)).toBe(80)
    expect(resolveAutoCompactionTriggerPercent(null)).toBe(80)
    expect(resolveAutoCompactionTriggerPercent('70')).toBe(80)
    expect(resolveAutoCompactionTriggerPercent(Number.NaN)).toBe(80)
    expect(resolveAutoCompactionTriggerPercent(Number.POSITIVE_INFINITY)).toBe(80)
    expect(resolveAutoCompactionTriggerPercent(4)).toBe(80)
    expect(resolveAutoCompactionTriggerPercent(96)).toBe(80)
    expect(resolveAutoCompactionTriggerPercent(80)).toBe(80)
    expect(resolveAutoCompactionTriggerPercent(5)).toBe(5)
    expect(resolveAutoCompactionTriggerPercent(50)).toBe(50)
    expect(resolveAutoCompactionTriggerPercent(82.5)).toBe(82.5)
    expect(resolveAutoCompactionTriggerPercent(95)).toBe(95)
  })
})

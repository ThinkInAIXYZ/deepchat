import { describe, expect, it } from 'vitest'
import { ModelStatusHelper } from '../../../src/main/provider/modelStatusHelper'

class MockElectronStore {
  private readonly data = new Map<string, unknown>()
  public getCallCount = 0
  public snapshotReadCount = 0

  get(key: string) {
    this.getCallCount += 1
    return this.data.get(key)
  }

  set(key: string, value: unknown) {
    this.data.set(key, value)
  }

  delete(key: string) {
    this.data.delete(key)
  }

  has(key: string) {
    return this.data.has(key)
  }

  get store() {
    this.snapshotReadCount += 1
    return Object.fromEntries(this.data.entries())
  }
}

describe('ModelStatusHelper.ensureModelStatus', () => {
  it('builds the persisted snapshot once and reuses it for batch lookups', () => {
    const store = new MockElectronStore()
    store.set('model_status_openai_gpt-5-4', true)
    store.set('model_status_openai_gpt-4-1', false)

    const helper = new ModelStatusHelper({
      store: store as any,
      setSetting: (key, value) => store.set(key, value),
      publishEvent: () => undefined
    })

    expect(helper.getBatchModelStatus('openai', ['gpt-5.4', 'gpt-4.1'])).toEqual({
      'gpt-5.4': true,
      'gpt-4.1': false
    })
    expect(helper.getBatchModelStatus('openai', ['gpt-5.4'])).toEqual({
      'gpt-5.4': true
    })

    expect(store.snapshotReadCount).toBe(1)
    expect(store.getCallCount).toBe(0)
  })

  it('keeps the in-memory snapshot in sync after writes and deletes', () => {
    const store = new MockElectronStore()
    const helper = new ModelStatusHelper({
      store: store as any,
      setSetting: (key, value) => store.set(key, value),
      publishEvent: () => undefined
    })

    expect(helper.getModelStatus('openai', 'gpt-5.4')).toBe(false)
    expect(store.snapshotReadCount).toBe(1)

    helper.setModelStatus('openai', 'gpt-5.4', true)
    expect(helper.getBatchModelStatus('openai', ['gpt-5.4'])).toEqual({
      'gpt-5.4': true
    })

    helper.deleteModelStatus('openai', 'gpt-5.4')
    expect(helper.getBatchModelStatus('openai', ['gpt-5.4'])).toEqual({
      'gpt-5.4': false
    })
    expect(store.snapshotReadCount).toBe(1)
  })

  it('removes every persisted model status for a provider in one pass', () => {
    const store = new MockElectronStore()
    store.set('model_status_v2_openai|gpt-5.4', true)
    store.set('model_status_v2_openai|gpt-4.1', false)
    store.set('model_status_v2_anthropic|claude-3.5-sonnet', true)

    const helper = new ModelStatusHelper({
      store: store as any,
      setSetting: (key, value) => store.set(key, value),
      publishEvent: () => undefined
    })

    helper.deleteProviderModelStatuses('openai')

    expect(helper.getBatchModelStatus('openai', ['gpt-5.4', 'gpt-4.1'])).toEqual({
      'gpt-5.4': false,
      'gpt-4.1': false
    })
    expect(helper.getBatchModelStatus('anthropic', ['claude-3.5-sonnet'])).toEqual({
      'claude-3.5-sonnet': true
    })
  })
})

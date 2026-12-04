import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { mount, type VueWrapper } from '@vue/test-utils'
import { nextTick } from 'vue'
import Loading from '../../../src/renderer/splash/loading.vue'
import type {
  DatabaseRecoveryRequestPayload,
  DatabaseUnlockProgressPayload,
  DatabaseUnlockRequestPayload
} from '../../../src/shared/contracts/databaseSecurity'

let unlockRequestListener: ((payload: DatabaseUnlockRequestPayload) => void) | undefined
let unlockProgressListener: ((payload: DatabaseUnlockProgressPayload) => void) | undefined
let recoveryRequestListener: ((payload: DatabaseRecoveryRequestPayload) => void) | undefined
let wrapper: VueWrapper | undefined

vi.mock('vue-i18n', () => ({
  useI18n: () => ({
    t: (key: string) =>
      key === 'settings.debug.splash.previewHint'
        ? 'Development preview — password submission is disabled.'
        : key
  })
}))

const mountLoading = () => {
  wrapper = mount(Loading)
  return wrapper
}

describe('splash loading', () => {
  beforeEach(() => {
    unlockRequestListener = undefined
    unlockProgressListener = undefined
    recoveryRequestListener = undefined

    window.deepchatSplash = {
      onUpdate: vi.fn(() => vi.fn()),
      onUnlockRequest: vi.fn((listener) => {
        unlockRequestListener = listener
        return vi.fn()
      }),
      onUnlockProgress: vi.fn((listener) => {
        unlockProgressListener = listener
        return vi.fn()
      }),
      onRecoveryRequest: vi.fn((listener) => {
        recoveryRequestListener = listener
        return vi.fn()
      }),
      onDebugMode: vi.fn(() => vi.fn()),
      submitUnlock: vi.fn(),
      cancelUnlock: vi.fn(),
      submitRecovery: vi.fn(),
      cancelRecovery: vi.fn()
    }
  })

  afterEach(() => {
    wrapper?.unmount()
    wrapper = undefined
  })

  it('keeps the circular shell during system credential unlock', async () => {
    const wrapper = mountLoading()

    expect(unlockProgressListener).toBeTypeOf('function')
    unlockProgressListener?.({ active: true, safeStorageAvailable: true })
    await nextTick()

    expect(wrapper.get('.splash-shell').classes()).toContain('splash-shell')
    expect(wrapper.classes()).not.toContain('splash-shell--manual-unlock')
    expect(wrapper.get('.unlock-panel--system').text()).toContain('Unlocking local database')
  })

  it('uses the manual-unlock shell after a manual unlock request', async () => {
    const wrapper = mountLoading()

    expect(unlockRequestListener).toBeTypeOf('function')
    unlockRequestListener?.({
      requestId: 'request-1',
      reason: 'manual-required',
      safeStorageAvailable: true
    })
    await nextTick()

    expect(wrapper.classes()).toContain('splash-shell--manual-unlock')
    expect(wrapper.get('.unlock-panel--manual').exists()).toBe(true)
  })

  it('requires a second click before starting empty from a damaged database', async () => {
    const wrapper = mountLoading()

    recoveryRequestListener?.({
      requestId: 'recovery-1',
      kind: 'true-corruption',
      preservedPath: '/tmp/agent.db.corrupt.2026-08-17T00-00-00-000Z'
    })
    await nextTick()

    const startEmpty = wrapper.findAll('button').find((button) => button.text() === 'Start empty')
    expect(startEmpty).toBeTruthy()
    await startEmpty!.trigger('click')
    expect(window.deepchatSplash.submitRecovery).not.toHaveBeenCalled()
    await wrapper
      .findAll('button')
      .find((button) => button.text() === 'Confirm start empty')!
      .trigger('click')
    expect(window.deepchatSplash.submitRecovery).toHaveBeenCalledWith({
      requestId: 'recovery-1',
      action: 'start-empty'
    })
  })
})

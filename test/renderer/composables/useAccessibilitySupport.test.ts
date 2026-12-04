import { effectScope } from 'vue'
import { flushPromises } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import type { DeepchatBridge } from '@shared/contracts/bridge'
import { useAccessibilitySupport } from '@/composables/useAccessibilitySupport'

describe('native accessibility support', () => {
  it.each([false, true])(
    'settles readiness after the native lookup (failed: %s)',
    async (failed) => {
      const originalBridge = window.deepchat
      window.deepchat = {
        invoke: failed
          ? vi.fn().mockRejectedValue(new Error('device unavailable'))
          : vi.fn().mockResolvedValue({ info: { accessibilitySupportEnabled: false } }),
        on: vi.fn(() => vi.fn())
      } as unknown as DeepchatBridge
      const scope = effectScope()
      try {
        const support = scope.run(() => useAccessibilitySupport())!
        expect(support.accessibilityReady.value).toBe(false)
        await flushPromises()
        expect(support.accessibilityReady.value).toBe(true)
        expect(support.accessibilityEnabled.value).toBe(failed)
      } finally {
        scope.stop()
        window.deepchat = originalBridge
      }
    }
  )
})

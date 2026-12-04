import { describe, expect, it, vi } from 'vitest'
import type { DeepchatBridge } from '@shared/contracts/bridge'
import { createOnboardingClient } from '../../../src/renderer/api/OnboardingClient'

describe('OnboardingClient', () => {
  it('throws when onboarding response shape is invalid', async () => {
    const bridge: DeepchatBridge = {
      invoke: vi.fn(async () => ({})),
      on: vi.fn(() => vi.fn())
    }

    const client = createOnboardingClient(bridge)

    await expect(client.getState()).rejects.toThrow(
      '[OnboardingClient] Invalid state response from onboarding.getState'
    )
    await expect(client.start()).rejects.toThrow(
      '[OnboardingClient] Invalid state response from onboarding.start'
    )
    await expect(
      client.setStepStatus({
        stepId: 'select-provider',
        status: 'completed'
      })
    ).rejects.toThrow('[OnboardingClient] Invalid state response from onboarding.setStepStatus')
    await expect(client.complete()).rejects.toThrow(
      '[OnboardingClient] Invalid state response from onboarding.complete'
    )
    await expect(client.reset()).rejects.toThrow(
      '[OnboardingClient] Invalid state response from onboarding.reset'
    )
  })
})

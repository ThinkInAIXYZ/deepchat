import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as routes from '@shared/contracts/routes/onboarding.routes'
import type { GuidedOnboardingState, GuidedOnboardingStepId } from '@shared/contracts/routes'
import { getDeepchatBridge } from './core'

function isGuidedOnboardingState(value: unknown): value is GuidedOnboardingState {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false
  const record = value as Record<string, unknown>
  return (
    typeof record.status === 'string' &&
    typeof record.lastActiveAt === 'number' &&
    Array.isArray(record.steps)
  )
}

export function createOnboardingClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  const parseStateResponse = (
    routeName: string,
    result: unknown
  ): {
    state: GuidedOnboardingState
  } => {
    if (typeof result !== 'object' || result === null) {
      throw new Error(`[OnboardingClient] Invalid response shape from ${routeName}`)
    }

    const maybeState = (result as { state?: unknown }).state
    if (!isGuidedOnboardingState(maybeState)) {
      throw new Error(`[OnboardingClient] Invalid state response from ${routeName}`)
    }

    return { state: maybeState }
  }

  async function getState() {
    try {
      const result = await bridge.invoke(routes.onboardingGetStateRoute.name, {})
      return parseStateResponse(routes.onboardingGetStateRoute.name, result).state
    } catch (error) {
      console.error(`[OnboardingClient] ${routes.onboardingGetStateRoute.name} failed:`, error)
      throw error
    }
  }

  async function start(options: { force?: boolean; stepId?: GuidedOnboardingStepId } = {}) {
    try {
      const result = await bridge.invoke(routes.onboardingStartRoute.name, options)
      return parseStateResponse(routes.onboardingStartRoute.name, result).state
    } catch (error) {
      console.error(`[OnboardingClient] ${routes.onboardingStartRoute.name} failed:`, error)
      throw error
    }
  }

  async function setStepStatus(input: {
    stepId: GuidedOnboardingStepId
    status: 'in_progress' | 'completed' | 'skipped'
  }) {
    try {
      const result = await bridge.invoke(routes.onboardingSetStepStatusRoute.name, input)
      return parseStateResponse(routes.onboardingSetStepStatusRoute.name, result).state
    } catch (error) {
      console.error(`[OnboardingClient] ${routes.onboardingSetStepStatusRoute.name} failed:`, error)
      throw error
    }
  }

  async function complete(input: { force?: boolean } = {}) {
    try {
      const result = await bridge.invoke(routes.onboardingCompleteRoute.name, input)
      return parseStateResponse(routes.onboardingCompleteRoute.name, result).state
    } catch (error) {
      console.error(`[OnboardingClient] ${routes.onboardingCompleteRoute.name} failed:`, error)
      throw error
    }
  }

  async function reset() {
    try {
      const result = await bridge.invoke(routes.onboardingResetRoute.name, {})
      return parseStateResponse(routes.onboardingResetRoute.name, result).state
    } catch (error) {
      console.error(`[OnboardingClient] ${routes.onboardingResetRoute.name} failed:`, error)
      throw error
    }
  }

  return {
    getState,
    start,
    setStepStatus,
    complete,
    reset
  }
}

export type OnboardingClient = ReturnType<typeof createOnboardingClient>

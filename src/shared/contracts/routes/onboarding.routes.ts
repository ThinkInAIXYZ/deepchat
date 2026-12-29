import { defineRouteContract, type } from '../common'
import { GUIDED_ONBOARDING_STEP_IDS, GUIDED_ONBOARDING_VERSION } from '../../guidedOnboarding'

export const guidedOnboardingVersion = GUIDED_ONBOARDING_VERSION

export const guidedOnboardingStepIds = GUIDED_ONBOARDING_STEP_IDS

export type GuidedOnboardingStepId = (typeof guidedOnboardingStepIds)[number]

export type GuidedOnboardingStepStatus = 'pending' | 'in_progress' | 'completed' | 'skipped'

export type GuidedOnboardingStatus = 'idle' | 'active' | 'completed'

export type GuidedOnboardingStepState = {
  id: GuidedOnboardingStepId
  required: boolean
  status: GuidedOnboardingStepStatus
  startedAt: number | null
  completedAt: number | null
  skippedAt: number | null
}

export type GuidedOnboardingState = {
  version: typeof guidedOnboardingVersion
  status: GuidedOnboardingStatus
  startedAt: number | null
  completedAt: number | null
  lastActiveAt: number
  currentStepId: GuidedOnboardingStepId | null
  steps: GuidedOnboardingStepState[]
}

type OnboardingStateResult = { state: GuidedOnboardingState }

export const onboardingGetStateRoute = defineRouteContract({
  name: 'onboarding.getState',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<OnboardingStateResult>()
})

export const onboardingStartRoute = defineRouteContract({
  name: 'onboarding.start',
  acceptsEmptyInput: true,
  input: type<{ force?: boolean; stepId?: GuidedOnboardingStepId }>(),
  output: type<OnboardingStateResult>()
})

export const onboardingSetStepStatusRoute = defineRouteContract({
  name: 'onboarding.setStepStatus',
  input: type<{
    stepId: GuidedOnboardingStepId
    status: 'in_progress' | 'completed' | 'skipped'
  }>(),
  output: type<OnboardingStateResult>()
})

export const onboardingCompleteRoute = defineRouteContract({
  name: 'onboarding.complete',
  acceptsEmptyInput: true,
  input: type<{ force?: boolean }>(),
  output: type<OnboardingStateResult>()
})

export const onboardingResetRoute = defineRouteContract({
  name: 'onboarding.reset',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<OnboardingStateResult>()
})

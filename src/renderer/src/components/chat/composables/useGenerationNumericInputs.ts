import { ref, type Ref } from 'vue'
import type { SessionGenerationSettings } from '@shared/types/agent-interface'
import type { ReasoningPortrait } from '@shared/types/model-db'
import type {
  GenerationNumericField,
  GenerationNumericValidationCode
} from '@shared/utils/generationSettingsValidation'

export function useGenerationNumericInputs(options: {
  localSettings: Ref<SessionGenerationSettings | null>
  thinkingBudgetRange: Ref<ReasoningPortrait['budget'] | null>
  t: (key: string, values?: Record<string, unknown>) => string
  onDraftChange: () => void
}) {
  const { localSettings, t, onDraftChange } = options

  const activeNumericInput = ref<GenerationNumericField | null>(null)
  const numericInputDrafts = ref<Record<GenerationNumericField, string>>({
    temperature: '',
    topP: '',
    contextLength: '',
    maxTokens: '',
    timeout: '',
    thinkingBudget: ''
  })
  const numericInputErrors = ref<
    Record<GenerationNumericField, GenerationNumericValidationCode | null>
  >({
    temperature: null,
    topP: null,
    contextLength: null,
    maxTokens: null,
    timeout: null,
    thinkingBudget: null
  })
  const numericInputDirty = ref<Record<GenerationNumericField, boolean>>({
    temperature: false,
    topP: false,
    contextLength: false,
    maxTokens: false,
    timeout: false,
    thinkingBudget: false
  })

  const getCommittedNumericInputValue = (field: GenerationNumericField): string => {
    if (!localSettings.value) {
      return ''
    }

    switch (field) {
      case 'temperature':
        return String(localSettings.value.temperature)
      case 'topP': {
        const value = localSettings.value.topP
        return value === undefined ? '' : String(value)
      }
      case 'contextLength':
        return String(localSettings.value.contextLength)
      case 'maxTokens':
        return String(localSettings.value.maxTokens)
      case 'timeout':
        return String(localSettings.value.timeout)
      case 'thinkingBudget': {
        const value = localSettings.value.thinkingBudget
        return value === undefined ? '' : String(value)
      }
    }
  }

  const syncNumericInputDraft = (field: GenerationNumericField): void => {
    numericInputDrafts.value[field] = getCommittedNumericInputValue(field)
  }

  const clearNumericInputError = (field: GenerationNumericField): void => {
    numericInputErrors.value[field] = null
  }

  const setNumericInputError = (
    field: GenerationNumericField,
    code: GenerationNumericValidationCode
  ): void => {
    numericInputErrors.value[field] = code
  }

  const resetNumericInputFieldState = (field: GenerationNumericField): void => {
    clearNumericInputError(field)
    numericInputDirty.value[field] = false
    syncNumericInputDraft(field)
  }

  const resetNumericInputState = (): void => {
    activeNumericInput.value = null
    resetNumericInputFieldState('temperature')
    resetNumericInputFieldState('topP')
    resetNumericInputFieldState('contextLength')
    resetNumericInputFieldState('maxTokens')
    resetNumericInputFieldState('timeout')
    resetNumericInputFieldState('thinkingBudget')
  }

  const hasNumericInputError = (field: GenerationNumericField): boolean =>
    numericInputErrors.value[field] !== null

  const startNumericInputEdit = (field: GenerationNumericField): void => {
    activeNumericInput.value = field
    if (!hasNumericInputError(field)) {
      numericInputDirty.value[field] = false
      syncNumericInputDraft(field)
    }
  }

  const setNumericInputDraft = (field: GenerationNumericField, value: string | number): void => {
    if (activeNumericInput.value !== field) {
      activeNumericInput.value = field
    }
    const nextValue = typeof value === 'string' ? value : String(value)
    onDraftChange()
    numericInputDirty.value[field] = true
    numericInputDrafts.value[field] = nextValue
    clearNumericInputError(field)
  }

  const hasNumericInputChanged = (field: GenerationNumericField): boolean =>
    numericInputDirty.value[field]

  const hasNumericInputEdits = (): boolean =>
    Object.values(numericInputDirty.value).some(Boolean) ||
    Object.values(numericInputErrors.value).some(Boolean)

  const stopNumericInputEdit = (field: GenerationNumericField): void => {
    if (activeNumericInput.value === field) {
      activeNumericInput.value = null
    }
  }

  const getNumericInputValue = (field: GenerationNumericField): string => {
    if (activeNumericInput.value === field || hasNumericInputError(field)) {
      return numericInputDrafts.value[field]
    }
    return getCommittedNumericInputValue(field)
  }

  const getNumericInputErrorMessage = (field: GenerationNumericField): string => {
    const code = numericInputErrors.value[field]
    if (!code) {
      return ''
    }

    switch (code) {
      case 'finite_number':
        return t('chat.advancedSettings.validation.finiteNumber')
      case 'non_negative_integer':
        return t('chat.advancedSettings.validation.nonNegativeInteger')
      case 'context_length_non_positive':
        return t('settings.model.modelConfig.validation.contextLengthMin')
      case 'context_length_below_max_tokens':
        return t('chat.advancedSettings.validation.contextLengthAtLeastMaxTokens')
      case 'max_tokens_exceed_context_length':
        return t('chat.advancedSettings.validation.maxTokensWithinContextLength')
      case 'timeout_too_small':
        return t('settings.model.modelConfig.validation.timeoutMin')
      case 'timeout_too_large':
        return t('settings.model.modelConfig.validation.timeoutMax')
      case 'top_p_out_of_range':
        return t('chat.advancedSettings.validation.topPRange')
      case 'thinking_budget_too_small':
        return t('settings.model.modelConfig.thinkingBudget.validation.minValue')
      case 'thinking_budget_too_large':
        return t('settings.model.modelConfig.thinkingBudget.validation.maxValue', {
          max: options.thinkingBudgetRange.value?.max
        })
    }
  }

  return {
    activeNumericInput,
    numericInputDrafts,
    numericInputErrors,
    getCommittedNumericInputValue,
    syncNumericInputDraft,
    clearNumericInputError,
    setNumericInputError,
    resetNumericInputFieldState,
    resetNumericInputState,
    hasNumericInputError,
    hasNumericInputChanged,
    hasNumericInputEdits,
    startNumericInputEdit,
    setNumericInputDraft,
    stopNumericInputEdit,
    getNumericInputValue,
    getNumericInputErrorMessage
  }
}

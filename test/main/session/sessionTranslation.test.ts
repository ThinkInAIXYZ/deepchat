import { describe, expect, it, vi } from 'vitest'
import { SessionTranslation, resolveTranslationLanguage } from '@/session/sessionTranslation'

function createFixture() {
  const resolveBackend = vi.fn(() => ({ kind: 'deepchat' }))
  const resolveDeepChatAgentConfig = vi.fn(async () => ({}))
  const getDefaultModel = vi.fn(() => ({
    providerId: 'default-provider',
    modelId: 'default-model'
  }))
  const generateCompletion = vi.fn(async () => '  translated  ')
  const service = new SessionTranslation({
    agentManager: { resolveBackend } as never,
    agentSettings: { resolveDeepChatAgentConfig, getDefaultModel } as never,
    providerRuntime: { generateCompletion } as never
  })
  return {
    service,
    resolveBackend,
    resolveDeepChatAgentConfig,
    getDefaultModel,
    generateCompletion
  }
}

describe('SessionTranslation', () => {
  it('returns empty input without model work and rejects a missing model', async () => {
    const fixture = createFixture()
    await expect(fixture.service.translate('   ')).resolves.toBe('')
    expect(fixture.resolveBackend).not.toHaveBeenCalled()

    fixture.getDefaultModel.mockReturnValue(null)
    await expect(fixture.service.translate('hello')).rejects.toThrow(
      'No provider or model configured. Please set a default model in settings.'
    )
  })

  it.each([
    ['zh-CN', 'Simplified Chinese'],
    ['zh-Hant', 'Traditional Chinese'],
    ['ja-JP', 'Japanese'],
    ['ko-KR', 'Korean'],
    ['fr-FR', 'French'],
    ['de-DE', 'German'],
    ['es-ES', 'Spanish'],
    ['pt-BR', 'Portuguese'],
    ['ru-RU', 'Russian'],
    ['it-IT', 'Italian'],
    ['tr-TR', 'Turkish'],
    ['pl-PL', 'Polish'],
    ['da-DK', 'Danish'],
    ['fa-IR', 'Persian'],
    ['he-IL', 'Hebrew'],
    ['ar-SA', 'Arabic'],
    ['en-US', 'English'],
    ['unknown', 'English'],
    [undefined, 'English']
  ])('maps locale %s to %s', (locale, language) => {
    expect(resolveTranslationLanguage(locale)).toBe(language)
  })
})

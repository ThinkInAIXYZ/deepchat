import { describe, expect, it } from 'vitest'
import { convertDeepChatToNowledgeMemFormat } from '@/exporter/formats/nowledgeMemExporter'

function createConversation(temperature?: number) {
  return {
    id: 'conv-1',
    title: 'Test conversation',
    createdAt: 1700000000000,
    updatedAt: 1700000001000,
    settings: {
      modelId: 'gpt-4o',
      providerId: 'openai',
      systemPrompt: '',
      temperature,
      contextLength: 4000,
      maxTokens: 2048,
      enableSearch: false,
      artifacts: 0
    }
  } as never
}

describe('convertDeepChatToNowledgeMemFormat', () => {
  it('preserves temperature 0 instead of falling back to 0.7', () => {
    const result = convertDeepChatToNowledgeMemFormat(createConversation(0), [])
    expect(result.metadata?.conversation?.settings?.temperature).toBe(0)
  })

  it('defaults temperature to 0.7 when undefined', () => {
    const result = convertDeepChatToNowledgeMemFormat(createConversation(undefined), [])
    expect(result.metadata?.conversation?.settings?.temperature).toBe(0.7)
  })

  it('preserves non-zero temperature values', () => {
    const result = convertDeepChatToNowledgeMemFormat(createConversation(0.3), [])
    expect(result.metadata?.conversation?.settings?.temperature).toBe(0.3)
  })
})

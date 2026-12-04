import { describe, expect, it } from 'vitest'
import {
  applyAnthropicExplicitCacheBreakpoint,
  applyOpenAIChatExplicitCacheBreakpoint,
  resolvePromptCachePlan
} from '../../../src/main/provider/promptCacheStrategy'

describe('promptCacheStrategy', () => {
  it('disables every provider cache transport for isolated requests', () => {
    const plan = resolvePromptCachePlan({
      providerId: 'openai',
      apiType: 'openai_chat',
      intent: 'isolated',
      modelId: 'gpt-5',
      messages: [],
      conversationId: 'session-1'
    })

    expect(plan).toEqual({
      mode: 'disabled',
      ttl: null
    })
  })

  it('annotates the selected text block for explicit cache breakpoints', () => {
    const anthropicPlan = resolvePromptCachePlan({
      providerId: 'aws-bedrock',
      apiType: 'anthropic',
      intent: 'conversation',
      modelId: 'anthropic.claude-3-5-sonnet-20240620-v1:0',
      messages: [
        { role: 'user', content: [{ type: 'text', text: 'history' }] },
        { role: 'assistant', content: [{ type: 'text', text: 'stable reply' }] },
        { role: 'user', content: [{ type: 'text', text: 'latest question' }] }
      ]
    })
    const anthropicMessages = applyAnthropicExplicitCacheBreakpoint(
      [
        { role: 'user', content: [{ type: 'text', text: 'history' }] },
        { role: 'assistant', content: [{ type: 'text', text: 'stable reply' }] },
        { role: 'user', content: [{ type: 'text', text: 'latest question' }] }
      ] as any,
      anthropicPlan
    )

    expect(anthropicMessages[1]?.content?.[0]).toMatchObject({
      type: 'text',
      text: 'stable reply',
      cache_control: {
        type: 'ephemeral'
      }
    })

    const openAIPlan = resolvePromptCachePlan({
      providerId: 'openrouter',
      apiType: 'openai_chat',
      intent: 'conversation',
      modelId: 'anthropic/claude-sonnet-4',
      messages: [
        { role: 'user', content: 'history' },
        { role: 'assistant', content: 'stable reply' },
        { role: 'user', content: 'latest question' }
      ]
    })
    const openAIMessages = applyOpenAIChatExplicitCacheBreakpoint(
      [
        { role: 'user', content: 'history' },
        { role: 'assistant', content: 'stable reply' },
        { role: 'user', content: 'latest question' }
      ] as any,
      openAIPlan
    )

    expect(openAIMessages[1]).toMatchObject({
      role: 'assistant',
      content: [
        {
          type: 'text',
          text: 'stable reply',
          cache_control: {
            type: 'ephemeral'
          }
        }
      ]
    })
  })

  it('preserves non-text content while annotating the last reusable text block', () => {
    const messages = [
      {
        role: 'assistant',
        content: [
          { type: 'text', text: 'first block' },
          { type: 'image_url', image_url: { url: 'data:image/png;base64,AA==' } },
          {
            type: 'text',
            text: 'stable tail',
            provider_options: { vendor: { existing: true } }
          }
        ]
      },
      { role: 'user', content: 'latest question' }
    ] as any
    const plan = resolvePromptCachePlan({
      providerId: 'openrouter',
      apiType: 'openai_chat',
      intent: 'conversation',
      modelId: 'anthropic/claude-sonnet-4',
      messages
    })

    const result = applyOpenAIChatExplicitCacheBreakpoint(messages, plan)

    expect(result[0]?.content).toEqual([
      { type: 'text', text: 'first block' },
      { type: 'image_url', image_url: { url: 'data:image/png;base64,AA==' } },
      {
        type: 'text',
        text: 'stable tail',
        provider_options: { vendor: { existing: true } },
        cache_control: {
          type: 'ephemeral'
        }
      }
    ])
  })
})

import { describe, expect, it } from 'vitest'
import {
  normalizeGeminiBaseUrl,
  normalizeOllamaSdkHost,
  normalizeOllamaOpenAIBaseUrl,
  normalizeAzureBaseUrl
} from '@/provider/providerEndpoints'
import { normalizeVertexBaseUrl } from '@/provider/vertexSettings'

describe('provider metadata endpoints', () => {
  it('normalizes vertex express-mode base urls to the publishers/google prefix', () => {
    expect(normalizeVertexBaseUrl('https://zenmux.ai/api/vertex-ai', 'api-key', 'v1')).toBe(
      'https://zenmux.ai/api/vertex-ai/v1/publishers/google'
    )
    expect(normalizeVertexBaseUrl('https://zenmux.ai/api/vertex-ai/v1', 'api-key', 'v1')).toBe(
      'https://zenmux.ai/api/vertex-ai/v1/publishers/google'
    )
    expect(
      normalizeVertexBaseUrl(
        'https://zenmux.ai/api/vertex-ai/v1/publishers/google',
        'api-key',
        'v1'
      )
    ).toBe('https://zenmux.ai/api/vertex-ai/v1/publishers/google')
  })

  it('normalizes gemini base urls to a v1beta prefix', () => {
    expect(normalizeGeminiBaseUrl(undefined)).toBe(
      'https://generativelanguage.googleapis.com/v1beta'
    )
    expect(normalizeGeminiBaseUrl('https://api.newapi.ai')).toBe('https://api.newapi.ai/v1beta')
    expect(normalizeGeminiBaseUrl('https://api.newapi.ai/v1')).toBe('https://api.newapi.ai/v1beta')
    expect(normalizeGeminiBaseUrl('https://api.newapi.ai/v1beta')).toBe(
      'https://api.newapi.ai/v1beta'
    )
    expect(normalizeGeminiBaseUrl('https://api.newapi.ai/v1beta1')).toBe(
      'https://api.newapi.ai/v1beta1'
    )
  })

  it('normalizes Ollama base urls for SDK and OpenAI-compatible endpoints', () => {
    expect(normalizeOllamaSdkHost('http://localhost:11434')).toBe('http://localhost:11434')
    expect(normalizeOllamaSdkHost('http://localhost:11434/api')).toBe('http://localhost:11434')
    expect(normalizeOllamaSdkHost('http://localhost:11434/v1')).toBe('http://localhost:11434')
    expect(normalizeOllamaSdkHost('http://example.com/ollama/api')).toBe(
      'http://example.com/ollama'
    )

    expect(normalizeOllamaOpenAIBaseUrl('http://localhost:11434')).toBe('http://localhost:11434/v1')
    expect(normalizeOllamaOpenAIBaseUrl('http://localhost:11434/api')).toBe(
      'http://localhost:11434/v1'
    )
    expect(normalizeOllamaOpenAIBaseUrl('http://localhost:11434/v1')).toBe(
      'http://localhost:11434/v1'
    )
    expect(normalizeOllamaOpenAIBaseUrl('http://example.com/ollama/api')).toBe(
      'http://example.com/ollama/v1'
    )
  })

  it('preserves deployment-based azure urls and legacy api versions', () => {
    expect(
      normalizeAzureBaseUrl(
        'https://example.openai.azure.com/openai/deployments/deepchat-prod',
        undefined
      )
    ).toEqual({
      baseURL: 'https://example.openai.azure.com/openai',
      apiVersion: '2024-02-01',
      useDeploymentBasedUrls: true,
      deploymentName: 'deepchat-prod'
    })

    expect(
      normalizeAzureBaseUrl(
        'https://example.openai.azure.com/openai/deployments/deepchat-prod',
        '2025-04-01-preview'
      )
    ).toEqual({
      baseURL: 'https://example.openai.azure.com/openai',
      apiVersion: '2025-04-01-preview',
      useDeploymentBasedUrls: true,
      deploymentName: 'deepchat-prod'
    })
    expect(
      normalizeAzureBaseUrl(
        'https://example.openai.azure.com/openai/deployments/deepchat-prod/responses?api-version=2025-04-01-preview',
        'v1'
      )
    ).toMatchObject({ apiVersion: '2025-04-01-preview', deploymentName: 'deepchat-prod' })
  })
})

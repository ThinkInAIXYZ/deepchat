import { describe, expect, it } from 'vitest'
import type { LLM_PROVIDER } from '@shared/types/provider'
import { isProviderReadyForOnboarding } from '../../../src/renderer/settings/components/providerOnboardingReadiness'

const provider = (overrides: Partial<LLM_PROVIDER>): LLM_PROVIDER => ({
  id: 'test',
  name: 'Test',
  apiType: 'openai',
  apiKey: '',
  baseUrl: '',
  enable: true,
  ...overrides
})

describe('provider onboarding readiness', () => {
  it('accepts keyless Ollama and OAuth credentials without weakening credentialed providers', () => {
    expect(
      isProviderReadyForOnboarding(
        provider({ apiType: 'ollama', baseUrl: 'http://127.0.0.1:11434' })
      )
    ).toBe(true)
    expect(isProviderReadyForOnboarding(provider({ oauthToken: 'oauth-token' }))).toBe(true)
    expect(isProviderReadyForOnboarding(provider({}))).toBe(false)
    expect(isProviderReadyForOnboarding(provider({ id: 'chatgpt', apiType: 'chatgpt' }))).toBe(true)
    expect(
      isProviderReadyForOnboarding(provider({ id: 'chatgpt', apiType: 'chatgpt', enable: false }))
    ).toBe(false)
  })

  it('accepts a keyless local OpenLLM daemon but requires a key for the hosted endpoint', () => {
    const openllm = (overrides: Partial<LLM_PROVIDER>) =>
      provider({
        id: 'openllm',
        name: 'OpenLLM',
        apiType: 'openai-completions',
        baseUrl: 'http://127.0.0.1:8787/v1',
        ...overrides
      })

    expect(isProviderReadyForOnboarding(openllm({}))).toBe(true)
    expect(isProviderReadyForOnboarding(openllm({ baseUrl: 'http://localhost:8787/v1' }))).toBe(
      true
    )
    expect(isProviderReadyForOnboarding(openllm({ enable: false }))).toBe(false)
    expect(isProviderReadyForOnboarding(openllm({ baseUrl: 'https://api.openllm.sh/v1' }))).toBe(
      false
    )
    expect(
      isProviderReadyForOnboarding(
        openllm({ baseUrl: 'https://api.openllm.sh/v1', apiKey: 'sk-openllm' })
      )
    ).toBe(true)
    expect(
      isProviderReadyForOnboarding(
        provider({ id: 'litellm', apiType: 'openai-completions', baseUrl: 'http://127.0.0.1:4000' })
      )
    ).toBe(false)
  })

  it('accepts dory2-metal without a key only on this machine', () => {
    const dory2 = (baseUrl: string) =>
      provider({ id: 'dory2-metal', apiType: 'openai-completions', baseUrl })

    expect(isProviderReadyForOnboarding(dory2('http://127.0.0.1:8427/v1'))).toBe(true)
    expect(isProviderReadyForOnboarding(dory2('http://mac-studio.local:8427/v1'))).toBe(false)
  })

  it('recognizes Bedrock profiles and complete Vertex service-account credentials', () => {
    expect(
      isProviderReadyForOnboarding(
        provider({
          apiType: 'aws-bedrock',
          credential: {
            authMode: 'profile',
            profile: 'default',
            region: 'us-east-1',
            accessKeyId: '',
            secretAccessKey: ''
          }
        } as Partial<LLM_PROVIDER>)
      )
    ).toBe(true)
    expect(
      isProviderReadyForOnboarding(
        provider({
          apiType: 'vertex',
          projectId: 'project',
          location: 'us-central1',
          accountClientEmail: 'service@example.com',
          accountPrivateKey: 'private-key'
        } as Partial<LLM_PROVIDER>)
      )
    ).toBe(true)
  })
})

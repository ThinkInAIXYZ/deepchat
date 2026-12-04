import { describe, expect, it } from 'vitest'
import { buildPersistableMessageTracePayload } from '@/agent/shared/messageTracePayload'

describe('buildPersistableMessageTracePayload', () => {
  it('redacts sensitive headers/body with tail-4 mask strategy', () => {
    const result = buildPersistableMessageTracePayload({
      endpoint: 'https://api.example.com/v1/chat/completions',
      headers: {
        authorization: 'Bearer sk-very-secret-token',
        'x-api-key': 'plain-secret-key-1234',
        'content-type': 'application/json'
      },
      body: {
        token: 'body-token-9999',
        input_tokens: 42,
        nested: {
          api_key: 'nested-secret-key-8888',
          normal: 'keep-me'
        }
      }
    })

    const headers = JSON.parse(result.headersJson) as Record<string, string>
    const body = JSON.parse(result.bodyJson) as {
      token: string
      input_tokens: number
      nested: { api_key: string; normal: string }
    }

    expect(result.truncated).toBe(false)
    expect(headers.authorization).toMatch(/^Bearer \*+oken$/)
    expect(headers['x-api-key']).toMatch(/^\*+1234$/)
    expect(headers['content-type']).toBe('application/json')
    expect(body.token).toBe('body-token-9999')
    expect(body.input_tokens).toBe(42)
    expect(body.nested.api_key).toMatch(/^\*+8888$/)
    expect(body.nested.normal).toBe('keep-me')
  })
})

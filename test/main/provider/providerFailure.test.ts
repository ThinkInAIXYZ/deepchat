import {
  extractProviderFailureMetadata,
  sanitizeProviderFailureMetadata
} from '@/provider/providerFailure'
import { describe, expect, it } from 'vitest'

describe('provider failure metadata', () => {
  it('extracts retry signals without retaining unsafe AI SDK error fields', () => {
    const cause = Object.assign(new Error('socket reset'), { code: 'ECONNRESET' })
    const error = Object.assign(new Error('rate limited', { cause }), {
      message: 'rate limited',
      url: 'https://provider.example.com/chat',
      requestBodyValues: { secret: 'request-secret' },
      statusCode: 429,
      responseHeaders: {
        Authorization: 'Bearer response-secret',
        'Retry-After': '2',
        'Retry-After-Ms': '1500',
        'X-Should-Retry': 'true',
        'X-Trace-Secret': 'trace-secret'
      },
      responseBody: '{"secret":"response-secret"}',
      isRetryable: true,
      cause
    })

    const metadata = extractProviderFailureMetadata(error)

    expect(metadata).toEqual({
      statusCode: 429,
      code: 'ECONNRESET',
      retryable: true,
      retryHeaders: {
        'retry-after': '2',
        'retry-after-ms': '1500',
        'x-should-retry': 'true'
      }
    })
    expect(JSON.stringify(metadata)).not.toContain('secret')
    expect(JSON.stringify(metadata)).not.toContain('provider.example.com')
  })

  it('rejects invalid status, code, and header values at the serialization boundary', () => {
    expect(
      sanitizeProviderFailureMetadata({
        statusCode: 700,
        code: 'not a safe code',
        retryable: false,
        retryHeaders: {
          'retry-after': '2\r\nx-secret: leaked',
          'retry-after-ms': '9'.repeat(300),
          'x-should-retry': 'false',
          authorization: 'Bearer secret'
        }
      })
    ).toEqual({
      retryable: false,
      retryHeaders: { 'x-should-retry': 'false' }
    })
  })

  it('bounds cyclic cause traversal', () => {
    const error = Object.assign(new Error('outer'), { code: 'ETIMEDOUT' }) as Error & {
      cause?: unknown
    }
    error.cause = error

    expect(extractProviderFailureMetadata(error)).toEqual({ code: 'ETIMEDOUT' })
  })
})

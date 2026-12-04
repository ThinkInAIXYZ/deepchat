import { describe, expect, it } from 'vitest'
import { inspectContextOverflow, isContextWindowErrorLike } from '@/agent/shared/contextWindowError'

describe('isContextWindowErrorLike', () => {
  it('does not match SDK Error custom fields with quota or rate-limit details', () => {
    const quotaError = new Error('400 Bad Request') as Error & {
      response?: { data?: { error?: { message?: string } } }
    }
    quotaError.response = {
      data: {
        error: {
          message: 'rate limit exceeded: too many tokens per minute (TPM)'
        }
      }
    }

    expect(isContextWindowErrorLike(quotaError)).toBe(false)
  })

  it('bounds array-shaped provider error scanning', () => {
    const unrelatedErrors = Array.from({ length: 16 }, (_, index) => ({
      message: `unrelated provider error ${index}`
    }))

    expect(isContextWindowErrorLike({ errors: [...unrelatedErrors] })).toBe(false)
    expect(
      isContextWindowErrorLike({
        errors: [...unrelatedErrors, { message: 'input exceeds the context window' }]
      })
    ).toBe(false)
    expect(
      isContextWindowErrorLike({
        errors: [...unrelatedErrors.slice(0, 15), { message: 'input exceeds the context window' }]
      })
    ).toBe(true)
  })

  it.each([
    {
      message: 'Prompt has 142,321 tokens, maximum is 131,072 tokens.',
      actualTokens: 142321,
      limitTokens: 131072,
      limitScope: 'prompt',
      scope: 'prompt'
    },
    {
      message:
        "This model's maximum context length is 8,192 tokens. However, your messages resulted in 9,001 tokens.",
      actualTokens: 9001,
      limitTokens: 8192,
      limitScope: 'context',
      scope: 'messages'
    },
    {
      message: 'prompt is too long: 209859 tokens > 200000 maximum',
      actualTokens: 209859,
      limitTokens: 200000,
      limitScope: 'prompt',
      scope: 'prompt'
    },
    {
      message: 'input length and max_tokens exceed context limit: 7000 + 4000 > 8192',
      actualTokens: 11000,
      limitTokens: 8192,
      limitScope: 'context',
      scope: 'request'
    },
    {
      message: 'input token count (9000) exceeds the maximum number of tokens allowed (8192)',
      actualTokens: 9000,
      limitTokens: 8192,
      limitScope: 'prompt',
      scope: 'input'
    }
  ])('extracts explicit provider context numbers from $message', (fixture) => {
    expect(inspectContextOverflow(fixture.message)).toEqual({
      matched: true,
      actualTokens: fixture.actualTokens,
      limitTokens: fixture.limitTokens,
      limitScope: fixture.limitScope,
      scope: fixture.scope,
      confidence: 'explicit'
    })
  })

  it('continues past a qualitative wrapper to an explicit nested provider limit', () => {
    expect(
      inspectContextOverflow({
        message: 'context length exceeded',
        response: {
          data: {
            error: { message: 'Prompt has 142321 tokens, maximum is 131072 tokens.' }
          }
        }
      })
    ).toMatchObject({
      matched: true,
      actualTokens: 142321,
      limitTokens: 131072,
      confidence: 'explicit'
    })
  })

  it('prefers a complete nested observation over a limit-only wrapper', () => {
    expect(
      inspectContextOverflow({
        message: 'maximum context length is 131072 tokens',
        response: {
          data: {
            error: { message: 'Prompt has 142321 tokens, maximum is 131072 tokens.' }
          }
        }
      })
    ).toEqual({
      matched: true,
      actualTokens: 142321,
      limitTokens: 131072,
      limitScope: 'prompt',
      scope: 'prompt',
      confidence: 'explicit'
    })
  })

  it.each([
    {
      message: 'Input has 9,001 tokens, maximum is 8,192 tokens.',
      scope: 'input'
    },
    {
      message: 'Message has 9,001 tokens, maximum is 8,192 tokens.',
      scope: 'messages'
    },
    {
      message: 'Request has 9,001 tokens, maximum is 8,192 tokens.',
      scope: 'request'
    },
    {
      message: 'Schema has too many tokens; maximum is 8,192 tokens.',
      scope: 'unknown'
    }
  ])('does not promote a field-scoped limit from $message', ({ message, scope }) => {
    const facts = inspectContextOverflow(message)

    expect(facts).toMatchObject({ matched: true, scope })
    expect(facts).not.toHaveProperty('limitTokens')
    expect(facts).not.toHaveProperty('limitScope')
  })

  it.each([
    'context window exceeded; configured context length: 8192 tokens',
    'context window exceeded; requested context length: 8192 tokens',
    'maximum context length is 8. tokens',
    'maximum context length is 8.5 tokens',
    'maximum context length is 8__192 tokens',
    'maximum context length is 1,234.567 tokens'
  ])('does not promote non-authoritative or malformed limits from %s', (message) => {
    const facts = inspectContextOverflow(message)
    expect(facts).toMatchObject({
      matched: true,
      confidence: 'qualitative'
    })
    expect(facts).not.toHaveProperty('limitTokens')
  })
})

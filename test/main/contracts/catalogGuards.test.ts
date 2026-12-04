import { AssistantMessageBlockSchema } from '@shared/contracts/common'

describe('contract runtime guards', () => {
  it('rejects non-JSON values in assistant block extra', () => {
    expect(() =>
      AssistantMessageBlockSchema.parse({
        type: 'content',
        content: 'hello',
        status: 'pending',
        timestamp: 1,
        extra: {
          invalid: () => 'nope'
        }
      })
    ).toThrow()
  })
})

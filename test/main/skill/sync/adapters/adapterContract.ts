import { describe, expect, it } from 'vitest'
import type {
  CanonicalSkill,
  IFormatAdapter,
  ParseContext
} from '../../../../../src/shared/types/skillSync'

export function markdown(frontmatter: string, body: string) {
  return `---\n${frontmatter}\n---\n\n${body}`
}

export function describeDetection(
  adapter: IFormatAdapter,
  cases: [name: string, content: string, detected: boolean][]
) {
  describe('detect', () => {
    it.each(cases)('%s', (_name, content, detected) => {
      expect(adapter.detect(content)).toBe(detected)
    })
  })
}

export function createSkill(overrides: Partial<CanonicalSkill> = {}): CanonicalSkill {
  return { name: 'test', description: 'Test', instructions: 'Content', ...overrides }
}

export function checkRoundTrip(
  adapter: IFormatAdapter,
  original: string,
  context: ParseContext,
  expected: Partial<CanonicalSkill>
) {
  const parsed = adapter.parse(original, context)
  expect(parsed).toMatchObject(expected)
  const serialized = adapter.serialize(parsed)
  const reparsed = adapter.parse(serialized, context)
  expect(reparsed.name).toBe(parsed.name)
  expect(reparsed.description).toBe(parsed.description)
  return { parsed, reparsed }
}

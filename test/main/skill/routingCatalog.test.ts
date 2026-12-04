import { estimateTokenCount } from 'tokenx'
import { describe, expect, it } from 'vitest'
import type { SkillMetadata } from '../../../src/shared/types/skill'
import { SKILL_NAME_MAX_LENGTH } from '../../../src/shared/types/skill'
import {
  SKILL_LIST_RESULT_MAX_TOKENS,
  SKILL_ROUTING_DESCRIPTION_MAX_BYTES,
  SKILL_ROUTING_DESCRIPTION_MAX_CODE_POINTS,
  buildSkillListResult,
  projectSkillRoutingCards,
  renderSkillRoutingCatalogWithinBudget
} from '../../../src/main/skill/routingCatalog'

function metadata(
  name: string,
  description: string,
  overrides: Partial<SkillMetadata> = {}
): SkillMetadata {
  return {
    name,
    description,
    path: `/skills/${name}/SKILL.md`,
    skillRoot: `/skills/${name}`,
    ...overrides
  }
}

describe('skill routing catalog', () => {
  it('keeps every rendered catalog inside the assigned token budget', () => {
    const cards = projectSkillRoutingCards(
      Array.from({ length: 200 }, (_, index) =>
        metadata(
          `skill-${index.toString().padStart(3, '0')}`,
          `Description ${index} ${'large routing description '.repeat(100)}`,
          { category: `category-${index % 5}` }
        )
      )
    )

    for (const budget of [0, 40, 80, 160, 500, 2_000]) {
      const projection = renderSkillRoutingCatalogWithinBudget(cards, budget)
      expect(estimateTokenCount(projection.content)).toBeLessThanOrEqual(budget)
      expect(projection.report.estimatedTokens).toBe(estimateTokenCount(projection.content))
    }
  })

  it('rejects invalid source names and guarantees accepted name-only cards fit', () => {
    const validName = `a${'b'.repeat(SKILL_NAME_MAX_LENGTH - 1)}`
    const invalidName = `a${'b'.repeat(SKILL_NAME_MAX_LENGTH)}`
    const cards = projectSkillRoutingCards([
      metadata(validName, 'valid'),
      metadata(invalidName, 'invalid')
    ])
    const result = buildSkillListResult(
      [metadata(validName, 'valid'), metadata(invalidName, 'invalid')],
      [],
      [],
      { limit: 1 }
    )

    expect(cards.map((card) => card.name)).toEqual([validName])
    expect(result.skills.map((skill) => skill.name)).toEqual([validName])
    expect(result.nextCursor).toBeUndefined()
  })

  it('searches bounded routing descriptions without retaining oversized tails', () => {
    const skills = [
      metadata('database-safety', `rollback-protocol ${'😀'.repeat(1_000_000)} private-tail`, {
        path: '/private/database-safety/SKILL.md',
        skillRoot: '/private/database-safety',
        metadata: { secret: 'do-not-return', tags: ['database'] },
        allowedTools: ['exec']
      })
    ]

    const result = buildSkillListResult(skills, [], [], {
      query: 'rollback-protocol'
    })
    const serialized = JSON.stringify(result)

    expect(result.skills.map((skill) => skill.name)).toEqual(['database-safety'])
    expect(serialized).not.toContain('/private')
    expect(serialized).not.toContain('do-not-return')
    expect(serialized).not.toContain('allowedTools')
    expect(estimateTokenCount(serialized)).toBeLessThanOrEqual(SKILL_LIST_RESULT_MAX_TOKENS)
    expect(Buffer.byteLength(result.skills[0].description ?? '', 'utf8')).toBeLessThanOrEqual(
      SKILL_ROUTING_DESCRIPTION_MAX_BYTES
    )
    expect(buildSkillListResult(skills, [], [], { query: 'private-tail' }).skills).toEqual([])
  })

  it('uses the documented lexical ranking tiers and normalized whitespace', () => {
    const skills = [
      metadata('sql', 'exact'),
      metadata('sql-helper', 'prefix'),
      metadata('alias-match', 'alias', { metadata: { aliases: ['sql'] } }),
      metadata('category-match', 'category', { category: 'sql' }),
      metadata('description-match', 'uses sql safely'),
      metadata('whitespace-match', 'data\n\tmigration guide')
    ]

    expect(
      buildSkillListResult(skills, [], [], { query: 'sql', limit: 20 }).skills.map(
        (skill) => skill.name
      )
    ).toEqual(['sql', 'sql-helper', 'alias-match', 'category-match', 'description-match'])
    expect(
      buildSkillListResult(skills, [], [], { query: 'data migration' }).skills.map(
        (skill) => skill.name
      )
    ).toEqual(['whitespace-match'])
  })

  it('keeps cursors valid when only an unsearchable description tail changes', () => {
    const searchablePrefix = `needle ${'p'.repeat(SKILL_ROUTING_DESCRIPTION_MAX_CODE_POINTS)}`
    const first = metadata('first', `${searchablePrefix} first-tail`)
    const skills = [first, metadata('second', 'needle second')]
    const firstPage = buildSkillListResult(skills, [], [], { query: 'needle', limit: 1 })

    expect(firstPage.nextCursor).toBeTypeOf('string')
    first.description = `${searchablePrefix} revised-tail`

    expect(
      buildSkillListResult(skills, [], [], {
        query: 'needle',
        cursor: firstPage.nextCursor,
        limit: 1
      }).skills.map((skill) => skill.name)
    ).toEqual(['second'])
  })

  it('bounds metadata candidate scanning and query normalization input', () => {
    const aliases = Array.from({ length: 129 }, (_, index) =>
      index === 128 ? 'hidden-tail' : index
    )
    const skill = metadata('bounded', 'bounded', { metadata: { aliases } })

    expect(buildSkillListResult([skill], [], [], { query: 'hidden-tail' }).skills).toEqual([])
    expect(() => buildSkillListResult([skill], [], [], { query: 'a'.repeat(1_025) })).toThrow(
      'query exceeds 1024 UTF-8 bytes'
    )
  })

  it('rejects non-canonical and offset-tampered cursors', () => {
    const skills = [
      metadata('first', 'first'),
      metadata('second', 'second'),
      metadata('third', 'third')
    ]
    const firstPage = buildSkillListResult(skills, [], [], { limit: 1 })
    const cursor = firstPage.nextCursor as string
    const payload = JSON.parse(Buffer.from(cursor, 'base64url').toString('utf8')) as {
      o: number
    }
    payload.o = 2
    const tamperedCursor = Buffer.from(JSON.stringify(payload), 'utf8').toString('base64url')

    expect(() => buildSkillListResult(skills, [], [], { cursor: `${cursor}!`, limit: 1 })).toThrow(
      'cursor is invalid'
    )
    expect(() =>
      buildSkillListResult(skills, [], [], { cursor: tamperedCursor, limit: 1 })
    ).toThrow('cursor signature is invalid')
  })
})

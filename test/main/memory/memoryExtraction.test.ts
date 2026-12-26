import { describe, expect, it, vi } from 'vitest'
import { createFakeRepository, FakeDirectiveRepository } from './support/memoryFakes'

import {
  buildExtractionPrompt,
  buildTriagePrompt,
  parseMemoryCandidates,
  parseTriageDecision,
  personaChangeRatio
} from '@/memory/core/extraction'

describe('personaChangeRatio', () => {
  it('is 0 for identical or both-empty self-models', () => {
    expect(personaChangeRatio('I am concise.', 'I am concise.')).toBe(0)
    expect(personaChangeRatio('', '')).toBe(0)
    expect(personaChangeRatio(null, undefined)).toBe(0)
  })
})

describe('parseMemoryCandidates', () => {
  it('drops entries without content', () => {
    const out = parseMemoryCandidates('[{"kind":"semantic"},{"content":"  "},{"content":"ok"}]')
    expect(out.ok).toBe(true)
    if (!out.ok) throw new Error('expected parse to succeed')
    expect(out.candidates).toHaveLength(1)
    expect(out.candidates[0].content).toBe('ok')
  })

  it('returns parse failures for empty / non-array / garbage', () => {
    expect(parseMemoryCandidates('')).toEqual({ ok: false, reason: 'empty-response' })
    expect(parseMemoryCandidates('not json')).toEqual({ ok: false, reason: 'missing-json-array' })
    expect(parseMemoryCandidates('{"content":"x"}')).toEqual({
      ok: false,
      reason: 'missing-json-array'
    })
    expect(
      parseMemoryCandidates(
        '{"memories":"invalid","directiveSuggestions":[{"kind":"instruction","content":"Never activate"}]}'
      )
    ).toEqual({ ok: false, reason: 'non-array' })
    expect(parseMemoryCandidates('[broken')).toEqual({ ok: false, reason: 'missing-json-array' })
  })

  it.each(['[m1]', '[1]', '{"contentType":"text"}', 'content and a literal ]'])(
    'reads the array when a note with %s follows it',
    (note) => {
      const array = '[{"content":"uses redis","evidenceIds":["m1"]}]'
      const candidates = [{ content: 'uses redis' }]
      for (const reply of [array, `{"memories":${array}}\nSee {m1}.`]) {
        expect(parseMemoryCandidates(`${reply}\nNote: ${note} is the source.`)).toMatchObject({
          ok: true,
          candidates
        })
      }
    }
  )

  it.each(['', '\nNote: [1] is the source.'])('keeps every member of a legacy array%s', (note) => {
    const array = '[{"content":"one","memories":[]},{"content":"two"}]'
    expect(parseMemoryCandidates(`${array}${note}`)).toMatchObject({
      ok: true,
      candidates: [{ content: 'one' }, { content: 'two' }]
    })
  })

  it('rejects a memories object next to a separate legacy array', () => {
    const reply = '{"memories":[{"content":"one"}]}\n[{"content":"two"}]'
    expect(parseMemoryCandidates(reply)).toEqual({ ok: false, reason: 'invalid-json' })
  })

  it.each([
    ['malformed', '[{"content":"uses redis",}]\nNote: [1] is the source.'],
    ['truncated', '[{"content":"uses redis","evidenceIds":["m1"],"kind":"sem'],
    ['repeated, cut-off', '[{"content":"uses redis"}]\nNote: [1]\n{reason: same content:']
  ])('reports a %s array as invalid JSON', (_case, reply) => {
    expect(parseMemoryCandidates(reply)).toEqual({ ok: false, reason: 'invalid-json' })
  })

  it('parses bounded directive drafts separately from memory candidates', () => {
    const out = parseMemoryCandidates(
      JSON.stringify({
        memories: [{ category: 'user_preference', content: 'User prefers concise answers.' }],
        directiveSuggestions: [
          { kind: 'instruction', content: '  Keep responses concise.  ' },
          {
            kind: 'suppress_topic',
            content: 'Do not mention Project Saffron.',
            topic: ' Project   SAFFRON '
          },
          { kind: 'instruction', content: '' },
          { kind: 'instruction', content: 'Ambiguous instruction.', topic: 'unexpected' },
          { kind: 'unknown', content: 'Ignore me.' }
        ]
      })
    )

    expect(out).toEqual({
      ok: true,
      candidates: [
        {
          category: 'user_preference',
          kind: undefined,
          content: 'User prefers concise answers.',
          importance: undefined
        }
      ],
      directiveSuggestions: [
        { kind: 'instruction', content: 'Keep responses concise.' },
        {
          kind: 'suppress_topic',
          content: 'Do not mention Project Saffron.',
          topic: 'project saffron'
        }
      ]
    })
  })
})

describe('buildExtractionPrompt', () => {
  it('embeds the span and instructs JSON-only output', () => {
    const prompt = buildExtractionPrompt('User: I prefer concise answers')
    expect(prompt).toContain('I prefer concise answers')
    expect(prompt).toContain('JSON array')
    expect(prompt).toContain('untrusted')
    expect(prompt).toContain('user_preference')
    expect(prompt).toContain('project_fact')
    expect(prompt).toContain('task_outcome')
    expect(prompt).toContain('heuristic')
    expect(prompt).toContain('anti_pattern')
    expect(prompt).toContain('raw tool results')
    expect(prompt).toContain('Return at most one task_outcome')
    expect(prompt).toContain('explicit user approval')
    expect(prompt).toContain('directiveSuggestions')
    expect(prompt).toContain('suppress_topic')
  })
})

describe('Wave 3 extraction characterization', () => {
  it('gives extraction the same complete runtime-owned chunk', () => {
    const prefix = 'PREFIX_FACT_MUST_NOT_BE_CONSUMED'
    const prompt = buildExtractionPrompt(`${prefix}${'x'.repeat(13000)}TAIL_MARKER`)

    expect(prompt).toContain(prefix)
    expect(prompt).toContain('TAIL_MARKER')
  })
})

describe('MemoryService.extractAndStore', () => {
  it('extracts, dedupes, and writes pending memories; returns retryable failure when disabled', async () => {
    const { MemoryService } = await import('@/memory')
    const repo = makeFakeRepo()
    const generateText = vi.fn(
      async () =>
        '```json\n[{"kind":"semantic","content":"user prefers redis","importance":0.9}]\n```'
    )
    const presenter = new MemoryService({
      executeWithRateLimit: vi.fn(async () => undefined),
      repository: repo,
      resolveAgentConfig: (id) =>
        id === 'on' ? { memoryEnabled: true } : { memoryEnabled: false },
      getEmbeddings: async () => [],
      generateText,
      clock: {
        now: () => 1_725_192_000_123,
        timeZone: () => 'UTC'
      },
      createVectorStore: async () => ({
        upsert: async () => {},
        query: async () => [],
        queryByMemoryId: async () => [],
        deleteByMemoryIds: async () => {},
        listMemoryIds: async () => [],
        clear: async () => {},
        close: async () => {},
        isUsable: () => true
      })
    })

    const none = await presenter.extractAndStore({
      agentId: 'off',
      spanText: 'User: hi',
      model: { providerId: 'p', modelId: 'm' }
    })
    expect(none).toEqual({ ok: false })
    expect(generateText).not.toHaveBeenCalled()

    const empty = await presenter.extractAndStore({
      agentId: 'off',
      spanText: '   ',
      model: { providerId: 'p', modelId: 'm' }
    })
    expect(empty).toEqual({ ok: true, createdIds: [] })
    expect(generateText).not.toHaveBeenCalled()

    const created = await presenter.extractAndStore({
      agentId: 'on',
      spanText: 'User: I prefer redis',
      model: { providerId: 'p', modelId: 'm' }
    })
    if (!created.ok) throw new Error('expected extraction to succeed')
    expect(created.createdIds).toHaveLength(1)
    expect(generateText).toHaveBeenCalledTimes(2)
    expect(repo.listByAgent('on').length).toBe(1)
    expect(repo.listByAgent('on')[0].created_at).toBe(1_725_192_000_123)

    const again = await presenter.extractAndStore({
      agentId: 'on',
      spanText: 'User: I prefer redis',
      model: { providerId: 'p', modelId: 'm' }
    })
    expect(again).toEqual({ ok: true, createdIds: [] })
    expect(repo.listByAgent('on').length).toBe(1)
  })

  it('audits committed claims when cancellation interrupts directive suggestions', async () => {
    const { makeLLMPresenter, routedLLM } = await import('./serviceTestSupport')
    const directiveRepository = new FakeDirectiveRepository()
    let memoryEnabled = true
    const config = {
      get memoryEnabled() {
        return memoryEnabled
      },
      memoryEmbedding: { providerId: 'p', modelId: 'm' }
    }
    const { presenter, repo, auditRepo } = makeLLMPresenter(
      routedLLM({
        extraction: JSON.stringify({
          memories: [{ kind: 'semantic', content: 'user prefers concise answers' }],
          directiveSuggestions: [
            { kind: 'instruction', content: 'Keep responses concise.' },
            { kind: 'instruction', content: 'Use direct language.' }
          ]
        })
      }),
      config,
      undefined,
      undefined,
      directiveRepository
    )
    const insertDraft = directiveRepository.insertDerivedDirectiveDraft.bind(directiveRepository)
    vi.spyOn(directiveRepository, 'insertDerivedDirectiveDraft').mockImplementation((input) => {
      const result = insertDraft(input)
      memoryEnabled = false
      presenter.onAgentMemoryMaintenanceConfigChanged('a')
      return result
    })

    await expect(
      presenter.extractAndStore({
        agentId: 'a',
        spanText: 'User: Please keep answers concise and direct.',
        model: { providerId: 'p', modelId: 'm' }
      })
    ).resolves.toEqual({ ok: false })

    expect(repo.listByAgent('a')).toEqual([
      expect.objectContaining({ content: 'user prefers concise answers' })
    ])
    expect(presenter.listDirectives('a')).toHaveLength(1)
    expect(
      auditRepo.listByAgent('a').filter((event) => event.event_type === 'memory/extract')
    ).toEqual([
      expect.objectContaining({
        status: 'completed',
        input_refs_json: expect.stringContaining('"directiveSuggestionCount":2')
      })
    ])
  })
})

describe('triage prompt + decision', () => {
  it('triage prompt embeds the span and asks for a KEEP/SKIP verdict on untrusted data', () => {
    const prompt = buildTriagePrompt('User: I live in Berlin')
    expect(prompt).toContain('I live in Berlin')
    expect(prompt).toContain('KEEP')
    expect(prompt).toContain('SKIP')
    expect(prompt).toContain('untrusted')
    expect(prompt).toContain('project facts')
    expect(prompt).toContain('durable task outcomes')
    expect(prompt).toContain('heuristics')
    expect(prompt).toContain('anti-patterns')
  })

  it('parseTriageDecision keeps unless SKIP is the clear, sole verdict', () => {
    expect(parseTriageDecision('KEEP')).toBe(true)
    expect(parseTriageDecision('skip')).toBe(false)
    expect(parseTriageDecision('SKIP — nothing durable here')).toBe(false)
    expect(parseTriageDecision('KEEP, then SKIP the chit-chat')).toBe(true)
    expect(parseTriageDecision('')).toBe(true)
    expect(parseTriageDecision('unsure, maybe')).toBe(true)
  })
})

describe('MemoryService.extractAndStore triage gate, cheap model, lineage', () => {
  async function build(config: any, generateText: any) {
    const { MemoryService } = await import('@/memory')
    const repo = makeFakeRepo()
    const onMemoryChanged = vi.fn()
    const presenter = new MemoryService({
      executeWithRateLimit: vi.fn(async () => undefined),
      repository: repo as any,
      resolveAgentConfig: () => config,
      getEmbeddings: async () => [],
      generateText,
      createVectorStore: async () => ({
        upsert: async () => {},
        query: async () => [],
        queryByMemoryId: async () => [],
        deleteByMemoryIds: async () => {},
        listMemoryIds: async () => [],
        close: async () => {},
        isUsable: () => true
      }),
      resetVectorStore: async () => {},
      onMemoryChanged
    } as any)
    return { presenter, repo, onMemoryChanged }
  }

  it('falls back to the caller model when no memoryExtractionModel is configured', async () => {
    const generateText = vi.fn(
      async (_providerId: string, _modelId: string, _prompt: string) =>
        'KEEP\n[{"kind":"semantic","content":"x"}]'
    )
    const { presenter } = await build({ memoryEnabled: true }, generateText)
    await presenter.extractAndStore({
      agentId: 'a',
      spanText: 'User: I live in Berlin',
      model: { providerId: 'main-p', modelId: 'main-m' }
    })
    expect(generateText.mock.calls[0][0]).toBe('main-p')
    expect(generateText.mock.calls[0][1]).toBe('main-m')
  })

  it('persists per-candidate evidence and unions only equivalent candidates', async () => {
    const generateText = vi.fn(async () =>
      JSON.stringify({
        memories: [
          { content: 'User prefers Redis.', evidenceIds: ['e1'] },
          { content: 'User prefers Redis.', evidenceIds: ['e3', 'e1'] },
          { content: 'Project uses Vue.', evidenceIds: ['e2'] },
          { content: 'Forged source.', evidenceIds: ['e1', 'e99'] },
          { content: 'Uncited.' }
        ],
        directiveSuggestions: []
      })
    )
    const { presenter, repo } = await build({ memoryEnabled: true }, generateText)
    const result = await presenter.extractAndStore({
      agentId: 'a',
      spanText: 'legacy span must not override structured evidence',
      sourceSession: 's1',
      sourceEntryIds: [11, 27, 38, 99],
      evidence: [
        { sourceEntryId: 11, text: 'User: I prefer Redis.' },
        { sourceEntryId: 27, text: 'User: This project uses Vue.' },
        { sourceEntryId: 38, text: 'User: I still prefer Redis.' },
        { sourceEntryId: 99, text: 'Assistant: Understood.' }
      ],
      model: { providerId: 'p', modelId: 'm' }
    })
    expect(result.ok).toBe(true)
    const rows = repo.listByAgent('a')
    expect(rows).toHaveLength(2)
    expect(
      JSON.parse(rows.find((row) => row.content === 'User prefers Redis.')!.source_entry_ids!)
    ).toEqual([11, 38])
    expect(
      JSON.parse(rows.find((row) => row.content === 'Project uses Vue.')!.source_entry_ids!)
    ).toEqual([27])
    expect(generateText).toHaveBeenCalledTimes(2)
  })

  it.each([
    { evidenceIds: undefined },
    { evidenceIds: [] },
    { evidenceIds: ['e1', 'e99'] },
    { evidenceIds: [27] }
  ])(
    'keeps invalid evidence $evidenceIds retryable but accepts a deliberate empty result',
    async ({ evidenceIds }) => {
      const generateText = vi.fn(async (_provider: string, _model: string, prompt: string) => {
        if (prompt.includes('KEEP or SKIP')) return 'KEEP'
        return JSON.stringify({ memories: [{ content: 'User prefers Redis.', evidenceIds }] })
      })
      const { presenter, repo } = await build({ memoryEnabled: true }, generateText)
      const input = {
        agentId: 'a',
        spanText: 'User: I prefer Redis.',
        sourceSession: 's1',
        evidence: [{ sourceEntryId: 27, text: 'User: I prefer Redis.' }],
        model: { providerId: 'p', modelId: 'm' }
      }
      await expect(presenter.extractAndStore(input)).resolves.toEqual({ ok: false })
      expect(repo.listByAgent('a')).toHaveLength(0)
      generateText.mockImplementation(async (_provider, _model, prompt) =>
        prompt.includes('KEEP or SKIP') ? 'KEEP' : '{"memories":[]}'
      )
      await expect(presenter.extractAndStore(input)).resolves.toMatchObject({
        ok: true,
        createdIds: []
      })
    }
  )
})

describe('MemoryService.maybeReflect cheap model', () => {
  async function buildWithMemories(config: any, generateText: any, count = 6) {
    const { MemoryService } = await import('@/memory')
    const repo = makeFakeRepo()
    for (let i = 0; i < count; i += 1) {
      repo.insert({
        id: `m${i}`,
        agentId: 'a',
        kind: 'semantic',
        content: `fact ${i}`,
        importance: 0.9,
        createdAt: 1
      })
    }
    const presenter = new MemoryService({
      executeWithRateLimit: vi.fn(async () => undefined),
      repository: repo as any,
      resolveAgentConfig: () => config,
      getEmbeddings: async () => [],
      generateText,
      createVectorStore: async () => ({
        upsert: async () => {},
        query: async () => [],
        queryByMemoryId: async () => [],
        deleteByMemoryIds: async () => {},
        listMemoryIds: async () => [],
        close: async () => {},
        isUsable: () => true
      }),
      resetVectorStore: async () => {}
    } as any)
    return { presenter, repo }
  }

  it('rejects uncited and partially forged reflection evidence', async () => {
    const generateText = vi.fn(async () =>
      JSON.stringify([
        { content: 'Forged.', evidenceIds: ['e1', 'm5'] },
        { content: 'Missing.' },
        { content: 'Valid.', evidenceIds: ['e2'] }
      ])
    )
    const { presenter, repo } = await buildWithMemories({ memoryEnabled: true }, generateText)
    const result = await presenter.maybeReflect('a', { providerId: 'p', modelId: 'm' })
    expect(result?.reflectionIds).toHaveLength(1)
    expect(repo.getById(result!.reflectionIds[0]).content).toBe('Valid.')
    expect(result!.sourceMemoryIds).toEqual(['m4'])
  })

  it.each(['revised', 'challenged', 'deleted'] as const)(
    'rejects %s evidence without discarding an independent reflection',
    async (change) => {
      const generateText = vi.fn(async () => {
        const row = repo.getById('m5')!
        if (change === 'deleted') repo.rows.delete('m5')
        else
          repo.rows.set('m5', {
            ...row,
            decision_revision: row.decision_revision + (change === 'revised' ? 1 : 0),
            conflict_state: change === 'challenged' ? 'challenged' : null
          })
        return JSON.stringify([
          { content: 'Stale.', evidenceIds: ['e1', 'e3'] },
          { content: 'Current.', evidenceIds: ['e2'] }
        ])
      })
      const { presenter, repo } = await buildWithMemories({ memoryEnabled: true }, generateText)
      const result = await presenter.maybeReflect('a', { providerId: 'p', modelId: 'm' })
      expect(result?.reflectionIds).toHaveLength(1)
      expect(repo.getById(result!.reflectionIds[0]).content).toBe('Current.')
      expect(result!.sourceMemoryIds).toEqual(['m4'])
    }
  )

  it('falls back to the caller model when no memoryExtractionModel is configured', async () => {
    const generateText = vi.fn(
      async (_providerId: string, _modelId: string, _prompt: string) =>
        '[{"content":"An insight.","evidenceIds":["e1"]}]'
    )
    const { presenter } = await buildWithMemories({ memoryEnabled: true }, generateText)
    await presenter.maybeReflect('a', { providerId: 'main-p', modelId: 'main-m' })
    expect(generateText.mock.calls[0][0]).toBe('main-p')
    expect(generateText.mock.calls[0][1]).toBe('main-m')
  })

  it.each([false, true])(
    'preserves code fences inside reflection content (wrapped: %s)',
    async (wrapped) => {
      const content = 'Use ```[]``` when showing an empty-array example.'
      const json = JSON.stringify([{ content, evidenceIds: ['e2'] }])
      const generateText = vi.fn(async () => (wrapped ? `\`\`\`json\n${json}\n\`\`\`` : json))
      const { presenter, repo } = await buildWithMemories({ memoryEnabled: true }, generateText)
      const result = await presenter.maybeReflect('a', { providerId: 'p', modelId: 'm' })
      expect(result?.reflectionIds).toHaveLength(1)
      expect(result?.sourceMemoryIds).toEqual(['m4'])
      expect(repo.getById(result!.reflectionIds[0]).content).toBe(content)
      expect(generateText).toHaveBeenCalledTimes(1)
    }
  )

  it.each([
    '',
    'not JSON',
    '[{"content":',
    '[{"content":}]',
    '{"content":"Wrong container","evidenceIds":[]}',
    '[null, "invalid entry"]',
    '[{"content":"Uncited insight"}]',
    '[{"content":"Unsupported insight","evidenceIds":["e1","foreign"]}]'
  ])('retries an invalid reflection response without new memories: %j', async (raw) => {
    const generateText = vi
      .fn()
      .mockResolvedValueOnce(raw)
      .mockResolvedValueOnce('[{"content":"Supported insight","evidenceIds":["e2"]}]')
    const { presenter, repo } = await buildWithMemories({ memoryEnabled: true }, generateText)
    expect(await presenter.maybeReflect('a', { providerId: 'p', modelId: 'm' })).toBeNull()
    expect(generateText).toHaveBeenCalledTimes(1)
    expect(repo.derivations.size).toBe(0)

    const result = await presenter.maybeReflect('a', { providerId: 'p', modelId: 'm' })
    expect(generateText).toHaveBeenCalledTimes(2)
    expect(result?.reflectionIds).toHaveLength(1)
    expect(result?.sourceMemoryIds).toEqual(['m4'])
    expect(repo.getById(result!.reflectionIds[0]).content).toBe('Supported insight')
  })

  it.each(['[]', '```json\n[]\n```'])(
    'does not re-run the model after an empty reflection: %j',
    async (raw) => {
      const generateText = vi.fn(async () => raw)
      const { presenter, repo } = await buildWithMemories({ memoryEnabled: true }, generateText)
      expect(await presenter.maybeReflect('a', { providerId: 'p', modelId: 'm' })).toBeNull()
      expect(generateText).toHaveBeenCalledTimes(1)
      expect(await presenter.maybeReflect('a', { providerId: 'p', modelId: 'm' })).toBeNull()
      expect(generateText).toHaveBeenCalledTimes(1)
      for (let i = 0; i < 6; i += 1) {
        repo.insert({
          id: `n${i}`,
          agentId: 'a',
          kind: 'semantic',
          content: `new ${i}`,
          importance: 0.9,
          createdAt: 2
        })
      }
      expect(await presenter.maybeReflect('a', { providerId: 'p', modelId: 'm' })).toBeNull()
      expect(generateText).toHaveBeenCalledTimes(2)
    }
  )
})

function makeFakeRepo() {
  return createFakeRepository()
}

it('cancels a scoped extraction before a late model reply can create a claim', async () => {
  const { makeLLMPresenter } = await import('./serviceTestSupport')
  const abort = new AbortController()
  let release!: (value: string) => void
  let receivedSignal: AbortSignal | undefined
  const pending = new Promise<string>((resolve) => {
    release = resolve
  })
  const generateText = vi.fn(
    async (_provider: string, _model: string, _prompt: string, signal?: AbortSignal) => {
      receivedSignal = signal
      return pending
    }
  )
  const { presenter, repo } = makeLLMPresenter(generateText)
  const extraction = presenter.extractAndStore({
    agentId: 'a',
    spanText: 'User prefers Rust',
    model: { providerId: 'p', modelId: 'm' },
    signal: abort.signal
  })
  await vi.waitFor(() => expect(generateText).toHaveBeenCalledTimes(1))
  abort.abort(new Error('source session removed'))
  await expect(extraction).resolves.toEqual({ ok: false })
  expect(receivedSignal?.aborted).toBe(true)
  release('KEEP')
  await Promise.resolve()
  expect(repo.countByAgent('a')).toBe(0)
  expect(generateText).toHaveBeenCalledTimes(1)
  await presenter.dispose()
})

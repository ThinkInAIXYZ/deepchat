import { mkdtemp, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { KnowledgeService } from '@/knowledge'
import { KnowledgeDatabase } from '@/knowledge/database/knowledgeDatabase'
import { loadDuckDb } from '@/lib/loadDuckDb'
import type { BuiltinKnowledgeConfig } from '@shared/types/knowledge'

vi.mock('@/lib/loadDuckDb', () => ({
  loadDuckDb: vi.fn()
}))

describe('KnowledgeDatabase initialization', () => {
  let storageRoot: string | undefined

  afterEach(async () => {
    vi.restoreAllMocks()
    vi.mocked(loadDuckDb).mockReset()
    if (storageRoot) await rm(storageRoot, { recursive: true, force: true })
    storageRoot = undefined
  })

  it('cleans up and propagates a DuckDB load failure without caching the knowledge base', async () => {
    storageRoot = await mkdtemp(path.join(os.tmpdir(), 'deepchat-knowledge-init-'))
    const failure = new Error('DuckDB load failed')
    vi.mocked(loadDuckDb).mockRejectedValue(failure)
    const closeSpy = vi.spyOn(KnowledgeDatabase.prototype, 'close')
    const config: BuiltinKnowledgeConfig = {
      id: 'knowledge-1',
      description: 'Notes',
      embedding: { providerId: 'provider-1', modelId: 'embedding-1' },
      dimensions: 2,
      normalized: false,
      fragmentsNumber: 5,
      enabled: true
    }
    const service = new KnowledgeService({
      config: {
        getKnowledgeConfigs: vi.fn(() => [config]),
        diffKnowledgeConfigs: vi.fn(),
        setKnowledgeConfigs: vi.fn()
      } as never,
      storageRoot,
      files: {} as never,
      dialog: {} as never,
      embeddings: {} as never,
      events: { publishFileUpdated: vi.fn(), publishFileProgress: vi.fn() }
    })

    await expect(service.create(config)).rejects.toBe(failure)

    expect(closeSpy).toHaveBeenCalledTimes(1)
    const state = service as unknown as {
      knowledgeBases: Map<string, unknown>
      knowledgeBaseInitializations: Map<string, unknown>
    }
    expect(state.knowledgeBases.size).toBe(0)
    expect(state.knowledgeBaseInitializations.size).toBe(0)
  })
})

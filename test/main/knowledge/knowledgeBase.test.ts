import fs from 'node:fs'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { KnowledgeFileMessage } from '@shared/types/knowledge'
import { KnowledgeBase } from '@/knowledge/knowledgeBase'
import type {
  KnowledgeDatabasePort,
  KnowledgeEmbeddingPort,
  KnowledgeFilePort
} from '@/knowledge/ports'
import { KnowledgeTaskQueue } from '@/knowledge/taskQueue'
import { PDF_PAGE_SEPARATOR } from '@/utils/strings'

function createStore(
  options: { content?: string; mimeType?: string; chunkSize?: number; chunkOverlap?: number } = {}
) {
  const files = new Map<string, KnowledgeFileMessage>()
  const saveFile = async (file: KnowledgeFileMessage) => {
    files.set(file.id, structuredClone(file))
  }
  const database = {
    queryFile: vi.fn(async (id: string) => files.get(id) ?? null),
    queryFiles: vi.fn(async () => []),
    insertFile: vi.fn(saveFile),
    updateFile: vi.fn(saveFile),
    deleteFile: vi.fn(async (id: string) => {
      files.delete(id)
    }),
    insertChunks: vi.fn(async () => undefined),
    updateChunkStatus: vi.fn(async () => undefined),
    insertVector: vi.fn(async () => undefined),
    similarityQuery: vi.fn(async () => [])
  }
  const taskQueue = new KnowledgeTaskQueue(1)
  const events = {
    publishFileUpdated: vi.fn(),
    publishFileProgress: vi.fn()
  }
  const embeddings = {
    getEmbeddings: vi.fn<KnowledgeEmbeddingPort['getEmbeddings']>(async () => [[0.1, 0.2]])
  }
  const filePort = {
    getMimeType: async () => options.mimeType ?? 'text/markdown',
    prepareFileCompletely: async () => ({
      name: 'notes.md',
      content: options.content ?? 'A short note.',
      metadata: { fileSize: 13 }
    })
  }
  const store = new KnowledgeBase(
    database as unknown as KnowledgeDatabasePort,
    {
      id: 'knowledge-1',
      description: 'Notes',
      embedding: { providerId: 'provider-1', modelId: 'embedding-1' },
      dimensions: 2,
      normalized: false,
      fragmentsNumber: 5,
      enabled: true,
      chunkSize: options.chunkSize ?? 1000,
      chunkOverlap: options.chunkOverlap ?? 100,
      separators: ['\n']
    },
    taskQueue,
    filePort as KnowledgeFilePort,
    embeddings,
    events
  )
  return { database, embeddings, events, store, taskQueue }
}

describe('KnowledgeBase file processing', () => {
  let context: ReturnType<typeof createStore>

  beforeEach(() => {
    vi.spyOn(fs, 'existsSync').mockReturnValue(true)
    context = createStore()
  })

  afterEach(() => {
    context.taskQueue.destroy()
  })

  it('does not report a file as completed when only some chunks failed', async () => {
    const partial = createStore({
      content: 'alpha\nbravo\ncharlie\ndelta\necho\nfoxtrot',
      chunkSize: 12,
      chunkOverlap: 0
    })
    try {
      const { events, store, embeddings } = partial
      embeddings.getEmbeddings.mockRejectedValueOnce(new Error('embedding failed'))
      const { data: file } = await store.addFile('/tmp/notes.md')

      await vi.waitFor(async () => expect((await store.queryFile(file!.id))?.status).toBe('error'))
      const finalProgress = events.publishFileProgress.mock.calls.at(-1)![1]
      expect(finalProgress.total).toBeGreaterThan(1)
      expect(finalProgress.error).toBe(1)
      expect(finalProgress.completed).toBe(finalProgress.total - 1)
    } finally {
      partial.taskQueue.destroy()
    }
  })

  it.each([
    { name: 'is empty', content: '' },
    { name: 'has only whitespace', content: ' \n\t\n' },
    { name: 'has only characters that are not indexed', content: '#\n\\' },
    {
      name: 'is a scanned PDF',
      mimeType: 'application/pdf',
      content: PDF_PAGE_SEPARATOR.repeat(2)
    },
    {
      name: 'is a PDF with only characters that are not indexed',
      mimeType: 'application/pdf',
      content: ['#', '', ' \\ '].join(PDF_PAGE_SEPARATOR)
    }
  ])('reports a file as failed when it $name', async ({ name: _name, ...options }) => {
    const empty = createStore(options)
    try {
      const { database, events, store } = empty
      const { data: file } = await store.addFile('/tmp/notes.md')

      await vi.waitFor(() => expect(events.publishFileUpdated).toHaveBeenCalled())
      const saved = await store.queryFile(file!.id)
      expect(saved?.status).toBe('error')
      expect(saved?.metadata.errorReason).toBeTruthy()
      expect(events.publishFileUpdated).toHaveBeenLastCalledWith(saved)
      expect(database.insertChunks).not.toHaveBeenCalled()
    } finally {
      empty.taskQueue.destroy()
    }
  })

  it.each([
    {
      name: 'a PDF with text',
      mimeType: 'application/pdf',
      content: ['First', '', 'Last'].join(PDF_PAGE_SEPARATOR)
    },
    { name: 'another file', mimeType: 'text/markdown', content: PDF_PAGE_SEPARATOR }
  ])('indexes the page separators of $name', async ({ name: _name, ...options }) => {
    const { database, store, taskQueue } = createStore(options)
    try {
      await store.addFile('/tmp/notes.md')

      await vi.waitFor(() =>
        expect(database.insertChunks).toHaveBeenCalledWith([
          expect.objectContaining({ content: options.content.trim() })
        ])
      )
    } finally {
      taskQueue.destroy()
    }
  })

  it('aborts an in-flight embedding request when its file is deleted', async () => {
    const { database, embeddings, events, store, taskQueue } = context
    const aborted = vi.fn()
    let finishRequest!: (vectors: number[][]) => void
    embeddings.getEmbeddings.mockImplementationOnce(
      (_providerId, _modelId, _texts, signal) =>
        new Promise((resolve, reject) => {
          finishRequest = resolve
          signal?.addEventListener(
            'abort',
            () => {
              aborted()
              reject(signal.reason)
            },
            { once: true }
          )
        })
    )

    try {
      const { data: file } = await store.addFile('/tmp/notes.md')
      await vi.waitFor(() => expect(embeddings.getEmbeddings).toHaveBeenCalledTimes(1))
      await store.deleteFile(file!.id)

      expect(aborted).toHaveBeenCalledTimes(1)
      expect(await store.queryFile(file!.id)).toBeNull()
      expect(taskQueue.getStatus().totalTasks).toBe(0)
      expect(database.insertVector).not.toHaveBeenCalled()
      expect(database.updateChunkStatus).not.toHaveBeenCalled()
      expect(events.publishFileProgress).not.toHaveBeenCalled()
    } finally {
      finishRequest?.([[0.1, 0.2]])
    }
  })

  it('embeds chunks as documents and search terms as queries', async () => {
    const { embeddings, store } = context
    await store.addFile('/tmp/notes.md')
    await vi.waitFor(() => expect(embeddings.getEmbeddings).toHaveBeenCalled())
    expect(embeddings.getEmbeddings).toHaveBeenCalledWith(
      'provider-1',
      'embedding-1',
      ['A short note.'],
      expect.any(AbortSignal),
      { inputType: 'document', dimensions: 2 }
    )

    embeddings.getEmbeddings.mockClear()
    await store.similarityQuery('find me')
    expect(embeddings.getEmbeddings).toHaveBeenCalledWith(
      'provider-1',
      'embedding-1',
      ['find me'],
      undefined,
      { inputType: 'query', dimensions: 2 }
    )
  })
})

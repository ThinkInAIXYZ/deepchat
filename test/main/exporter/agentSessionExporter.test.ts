import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

const exporterSpies = vi.hoisted(() => ({
  buildContent: vi.fn(),
  generateFilename: vi.fn()
}))

vi.mock('@/exporter/formats/conversationExporter', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/exporter/formats/conversationExporter')>()
  exporterSpies.buildContent.mockImplementation(actual.buildConversationExportContent)
  exporterSpies.generateFilename.mockImplementation(actual.generateExportFilename)
  return {
    ...actual,
    buildConversationExportContent: exporterSpies.buildContent,
    generateExportFilename: exporterSpies.generateFilename
  }
})

import { AgentSessionExportService } from '@/exporter/agentSessionExporter'
import { OBSIDIAN_VAULT_PATH_SETTING_KEY } from '@/exporter/obsidianVault'

function createFixture(options?: {
  agentKind?: 'deepchat' | 'acp'
  title?: string
  generationSettings?: Record<string, unknown> | null
  modelConfig?: Record<string, unknown>
  nowledgeConfig?: { baseUrl: string; apiKey?: string; timeout: number }
  initialVaultPath?: string
  selectDirectory?: () => Promise<{ canceled: boolean; filePaths: string[] }>
}) {
  const session = {
    id: 'session-1',
    agentId: options?.agentKind === 'acp' ? 'acp-coder' : 'deepchat',
    title: options?.title ?? 'Export Target',
    projectDir: '/repo',
    isPinned: true,
    isDraft: false,
    sessionKind: 'regular' as const,
    parentSessionId: null,
    subagentMeta: null,
    createdAt: 100,
    updatedAt: 200
  }
  const messages = [
    {
      id: 'assistant-1',
      sessionId: 'session-1',
      orderSeq: 2,
      role: 'assistant' as const,
      content: JSON.stringify([
        { type: 'content', content: 'assistant result', status: 'success', timestamp: 120 }
      ]),
      status: 'sent' as const,
      isContextEdge: 0,
      metadata: JSON.stringify({
        model: 'metadata-model',
        provider: 'metadata-provider',
        inputTokens: 3,
        outputTokens: 4,
        totalTokens: 7
      }),
      createdAt: 120,
      updatedAt: 120
    },
    {
      id: 'user-1',
      sessionId: 'session-1',
      orderSeq: 1,
      role: 'user' as const,
      content: 'plain user fallback',
      status: 'sent' as const,
      isContextEdge: 0,
      metadata: '{}',
      createdAt: 110,
      updatedAt: 110
    },
    {
      id: 'pending-1',
      sessionId: 'session-1',
      orderSeq: 3,
      role: 'assistant' as const,
      content: 'must not export',
      status: 'pending' as const,
      isContextEdge: 0,
      metadata: '{}',
      createdAt: 130,
      updatedAt: 130
    }
  ]
  const handle = {
    snapshot: vi.fn(async () =>
      options?.agentKind === 'acp'
        ? { providerId: '', modelId: '' }
        : { providerId: 'runtime-provider', modelId: 'runtime-model' }
    ),
    settings: {
      getGenerationSettings: vi.fn(async () =>
        Object.hasOwn(options ?? {}, 'generationSettings')
          ? options?.generationSettings
          : {
              systemPrompt: 'system',
              temperature: 0.4,
              contextLength: 64000,
              maxTokens: 2048
            }
      )
    }
  }
  const settingsMap = new Map<string, unknown>()
  if (options?.initialVaultPath !== undefined) {
    settingsMap.set(OBSIDIAN_VAULT_PATH_SETTING_KEY, options.initialVaultPath)
  }
  const settings = {
    get: vi.fn((key: string) => settingsMap.get(key)),
    set: vi.fn((key: string, value: unknown) => {
      settingsMap.set(key, value)
    })
  }
  const selectDirectory = vi.fn(
    options?.selectDirectory ?? (async () => ({ canceled: true, filePaths: [] }))
  )
  const service = new AgentSessionExportService({
    nowledgeMemConnections: options?.nowledgeConfig
      ? ({ getExportConfig: () => ({ ...options.nowledgeConfig }) } as never)
      : undefined,
    agentManager: {
      resolveBackend: vi.fn(() => ({ kind: options?.agentKind ?? 'deepchat' })),
      resolveSessionHandle: vi.fn(() => ({ handle }))
    } as never,
    appSessionService: { get: vi.fn(() => session) } as never,
    transcript: { getMessages: vi.fn(async () => messages) } as never,
    providerSettings: {
      getModelConfig: vi.fn(() =>
        Object.hasOwn(options ?? {}, 'modelConfig')
          ? options?.modelConfig
          : { temperature: 0.7, contextLength: 32000, maxTokens: 8000 }
      )
    } as never,
    settings: settings as never,
    selectDirectory
  })
  return { service, messages, handle, settings, settingsMap, selectDirectory }
}

describe('AgentSessionExportService', () => {
  beforeEach(async () => {
    const actual = await vi.importActual<typeof import('@/exporter/formats/conversationExporter')>(
      '@/exporter/formats/conversationExporter'
    )
    vi.useFakeTimers()
    vi.setSystemTime(new Date('2026-07-13T01:02:03.456Z'))
    exporterSpies.buildContent.mockReset().mockImplementation(actual.buildConversationExportContent)
    exporterSpies.generateFilename.mockReset().mockImplementation(actual.generateExportFilename)
  })

  afterEach(() => {
    vi.useRealTimers()
    vi.unstubAllGlobals()
  })

  it('rejects a changed destination and a response without a persistence acknowledgement', async () => {
    const { service } = createFixture({
      nowledgeConfig: { baseUrl: 'https://mem.example', timeout: 5000 }
    })
    const fetchMock = vi.fn(async () => ({ ok: true, status: 200, json: async () => ({}) }))
    vi.stubGlobal('fetch', fetchMock)
    await expect(
      service.submitToNowledgeMem({
        sessionId: 'session-1',

        apiBaseUrl: 'https://different.example'
      })
    ).rejects.toThrow('destination changed')
    expect(fetchMock).not.toHaveBeenCalled()
    await expect(
      service.submitToNowledgeMem({
        sessionId: 'session-1',

        apiBaseUrl: 'https://mem.example'
      })
    ).rejects.toThrow('persistence acknowledgement')
  })

  it('accepts an already imported snapshot and never falls back to non-idempotent creation', async () => {
    const { service } = createFixture({
      nowledgeConfig: { baseUrl: 'https://mem.example', timeout: 5000 }
    })
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce({
        ok: true,
        status: 200,
        json: async () => ({
          success: true,
          failed_count: 0,
          results: [
            {
              success: true,
              already_existed: true,
              thread_id: 'deepchat-session-1',
              message_count: 2
            }
          ]
        })
      })
      .mockResolvedValueOnce({ ok: false, status: 404 })
    vi.stubGlobal('fetch', fetchMock)
    const input = {
      sessionId: 'session-1',

      apiBaseUrl: 'https://mem.example'
    }
    await expect(service.submitToNowledgeMem(input)).resolves.toEqual({
      threadId: 'deepchat-session-1'
    })
    await expect(service.submitToNowledgeMem(input)).rejects.toThrow('update Mem')
    expect(fetchMock).toHaveBeenCalledTimes(2)
    expect(
      fetchMock.mock.calls.every(([url]) => url === 'https://mem.example/threads/import')
    ).toBe(true)
  })

  it.each([
    ['markdown', 'export_deepchat_2026-07-13_01-02-03.md'],
    ['html', 'export_deepchat_2026-07-13_01-02-03.html'],
    ['txt', 'export_deepchat_2026-07-13_01-02-03.txt'],
    ['nowledge-mem', 'nowledge_mem_Export_Target_2026-07-13_01-02-03.json']
  ] as const)(
    'exports %s with compatible ordering and sent-message filtering',
    async (format, filename) => {
      const { service } = createFixture()
      const result = await service.export('session-1', format)

      expect(result.filename).toBe(filename)
      expect(result.content).toContain('plain user fallback')
      expect(result.content).toContain('assistant result')
      expect(result.content).not.toContain('must not export')
      expect(result.content.indexOf('plain user fallback')).toBeLessThan(
        result.content.indexOf('assistant result')
      )
      if (format === 'nowledge-mem') {
        expect(JSON.parse(result.content)).toMatchObject({ title: 'Export Target' })
      }
      const actual = await vi.importActual<
        typeof import('@/exporter/formats/conversationExporter')
      >('@/exporter/formats/conversationExporter')
      const [conversation, exportedMessages] = exporterSpies.buildContent.mock.calls.at(-1)!
      expect(result.content).toBe(
        actual.buildConversationExportContent(conversation, exportedMessages, format)
      )
    }
  )

  it.each([
    ['recorded counts', undefined, { input: 3, output: 4, total: 7 }],
    [
      'zero counts',
      { inputTokens: 0, outputTokens: 0, totalTokens: 0 },
      { input: 0, output: 0, total: 0 }
    ],
    ['a missing total', { inputTokens: 3, outputTokens: 4 }, { input: 3, output: 4, total: 7 }],
    [
      'an explicit zero total',
      { inputTokens: 3, outputTokens: 4, totalTokens: 0 },
      { input: 3, output: 4, total: 0 }
    ],
    ['unknown counts', {}, undefined]
  ])('exports %s to Nowledge Mem', async (_, metadata, expected) => {
    const { service, messages } = createFixture()
    if (metadata !== undefined) {
      messages[0].metadata = JSON.stringify(metadata)
    }

    const result = await service.export('session-1', 'nowledge-mem')
    const [, assistantMetadata] = JSON.parse(result.content).metadata.message_metadata
    if (expected === undefined) {
      expect(assistantMetadata).not.toHaveProperty('tokens')
    } else {
      expect(assistantMetadata.tokens).toEqual(expected)
    }
  })

  it.each(['markdown', 'html', 'txt', 'nowledge-mem'] as const)(
    'exports the exact sent OCR attachment snapshot in %s',
    async (format) => {
      const { service, messages } = createFixture()
      const userMessage = messages.find((message) => message.role === 'user')!
      userMessage.content = JSON.stringify({
        text: 'Review the receipt',
        files: [
          {
            name: 'receipt.png',
            path: '/tmp/receipt.png',
            mimeType: 'image/png',
            requestedRepresentation: 'ocr_text',
            resolvedRepresentation: {
              kind: 'ocr_text',
              text: 'exported receipt total 42',
              tokenCount: 5,
              truncated: false
            }
          }
        ],
        links: [],
        search: false,
        think: false
      })

      const result = await service.export('session-1', format)

      expect(result.content).toContain('OCR attachment text sent to the model')
      expect(result.content).toContain('exported receipt total 42')
    }
  )

  it('exports the persisted embedded PDF body without exporting unrelated attachment payloads', async () => {
    const { service, messages } = createFixture()
    const userMessage = messages.find((message) => message.role === 'user')!
    userMessage.content = JSON.stringify({
      text: 'Summarize the report',
      files: [
        {
          name: 'report.pdf',
          path: '/tmp/report.pdf',
          mimeType: 'application/pdf',
          content: 'embedded report body',
          resolvedRepresentation: { kind: 'embedded_text' }
        },
        {
          name: 'photo.png',
          path: '/tmp/photo.png',
          mimeType: 'image/png',
          content: 'data:image/png;base64,PRIVATE_IMAGE_BYTES',
          resolvedRepresentation: { kind: 'image' }
        }
      ],
      links: [],
      search: false,
      think: false
    })

    const result = await service.export('session-1', 'markdown')

    expect(result.content).toContain('Embedded PDF text sent to the model')
    expect(result.content).toContain('embedded report body')
    expect(result.content).not.toContain('PRIVATE_IMAGE_BYTES')
  })

  it.each(['markdown', 'html', 'txt', 'nowledge-mem'] as const)(
    'excludes sent compaction indicator rows from %s exports',
    async (format) => {
      const { service, messages } = createFixture()
      messages.push({
        id: 'dim:session:branch:compaction:5',
        sessionId: 'session-1',
        orderSeq: 4,
        role: 'assistant',
        content: JSON.stringify([
          {
            type: 'content',
            content: 'Conversation context compacted.',
            status: 'success',
            timestamp: 140
          }
        ]),
        status: 'sent',
        isContextEdge: 0,
        metadata: JSON.stringify({
          messageType: 'compaction',
          compactionStatus: 'compacted',
          compactionSummary: 'Earlier session background'
        }),
        createdAt: 140,
        updatedAt: 140
      })

      const result = await service.export('session-1', format)

      expect(result.content).toContain('plain user fallback')
      expect(result.content).toContain('assistant result')
      expect(result.content).not.toContain('Conversation context compacted.')
      if (format === 'nowledge-mem') {
        const thread = JSON.parse(result.content)
        expect(thread.messages).toHaveLength(2)
        expect(thread.messages.map((message: { role: string }) => message.role)).toEqual([
          'user',
          'assistant'
        ])
      }
    }
  )

  it('rejects Nowledge Mem submission when only compaction indicator rows are sent', async () => {
    const { service, messages } = createFixture({
      nowledgeConfig: { baseUrl: 'https://mem.example', timeout: 5000 }
    })
    messages.splice(0, messages.length, {
      id: 'dim:session:branch:compaction:5',
      sessionId: 'session-1',
      orderSeq: 1,
      role: 'assistant',
      content: JSON.stringify([
        {
          type: 'content',
          content: 'Conversation context compacted.',
          status: 'success',
          timestamp: 140
        }
      ]),
      status: 'sent',
      isContextEdge: 0,
      metadata: JSON.stringify({
        messageType: 'compaction',
        compactionStatus: 'compacted'
      }),
      createdAt: 140,
      updatedAt: 140
    })

    await expect(
      service.submitToNowledgeMem({
        sessionId: 'session-1',
        apiBaseUrl: 'https://mem.example'
      })
    ).rejects.toThrow('There are no sent messages to export')
  })

  it('locks generation-settings precedence and model-config fallbacks', async () => {
    const explicit = createFixture({
      generationSettings: {
        systemPrompt: 'explicit system',
        temperature: 0.3,
        contextLength: 12345,
        maxTokens: 678,
        thinkingBudget: 99,
        reasoningEffort: 'high',
        verbosity: 'high'
      },
      modelConfig: { temperature: 0.9, contextLength: 99999, maxTokens: 9999 }
    })
    await explicit.service.export('session-1', 'markdown')
    expect(exporterSpies.buildContent.mock.calls.at(-1)?.[0].settings).toMatchObject({
      systemPrompt: 'explicit system',
      temperature: 0.3,
      contextLength: 12345,
      maxTokens: 678,
      thinkingBudget: 99,
      reasoningEffort: 'high',
      verbosity: 'high'
    })

    exporterSpies.buildContent.mockClear()
    const fallback = createFixture({
      generationSettings: null,
      modelConfig: { temperature: 0.9, contextLength: 99999, maxTokens: 9999 }
    })
    await fallback.service.export('session-1', 'markdown')
    expect(exporterSpies.buildContent.mock.calls.at(-1)?.[0].settings).toMatchObject({
      systemPrompt: '',
      temperature: 0.9,
      contextLength: 99999,
      maxTokens: 9999,
      providerId: 'runtime-provider',
      modelId: 'runtime-model'
    })
  })

  it('remembers the selected Obsidian vault, exports in one click later, and avoids overwriting notes', async () => {
    const tempRoot = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'deepchat-obsidian-'))
    const vaultA = path.join(tempRoot, 'vault-a')
    const vaultB = path.join(tempRoot, 'vault-b')
    await fs.promises.mkdir(vaultA, { recursive: true })
    await fs.promises.mkdir(vaultB, { recursive: true })

    try {
      const { service, settingsMap, selectDirectory } = createFixture({
        title: 'Weekly: Plan/Review?.md',
        selectDirectory: async () => ({ canceled: false, filePaths: [vaultA] })
      })

      const expectedMarkdown = (await service.export('session-1', 'markdown')).content

      // First export asks the user for a vault folder and remembers it.
      const first = await service.exportToObsidian('session-1')
      expect(selectDirectory).toHaveBeenCalledTimes(1)
      expect(first).toEqual({
        status: 'exported',
        filename: 'Weekly Plan Review.md',
        filePath: path.join(vaultA, 'Weekly Plan Review.md'),
        vaultPath: vaultA
      })
      expect(settingsMap.get(OBSIDIAN_VAULT_PATH_SETTING_KEY)).toBe(vaultA)
      expect(await fs.promises.readFile(path.join(vaultA, 'Weekly Plan Review.md'), 'utf8')).toBe(
        expectedMarkdown
      )

      // Subsequent export saves in one click without re-prompting and assigns a unique filename.
      const second = await service.exportToObsidian('session-1')
      expect(selectDirectory).toHaveBeenCalledTimes(1)
      expect(second).toEqual({
        status: 'exported',
        filename: 'Weekly Plan Review (2).md',
        filePath: path.join(vaultA, 'Weekly Plan Review (2).md'),
        vaultPath: vaultA
      })
      expect(
        await fs.promises.readFile(path.join(vaultA, 'Weekly Plan Review (2).md'), 'utf8')
      ).toBe(expectedMarkdown)

      // Canceling a vault switch writes nothing and preserves the remembered vault.
      selectDirectory.mockResolvedValueOnce({ canceled: true, filePaths: [] })
      const canceled = await service.exportToObsidian('session-1', { chooseVault: true })
      expect(canceled).toEqual({ status: 'canceled' })
      expect(settingsMap.get(OBSIDIAN_VAULT_PATH_SETTING_KEY)).toBe(vaultA)
      expect((await fs.promises.readdir(vaultB)).length).toBe(0)

      // Choosing a new folder exports there and updates the remembered vault.
      selectDirectory.mockResolvedValueOnce({ canceled: false, filePaths: [vaultB] })
      const switched = await service.exportToObsidian('session-1', { chooseVault: true })
      expect(switched).toEqual({
        status: 'exported',
        filename: 'Weekly Plan Review.md',
        filePath: path.join(vaultB, 'Weekly Plan Review.md'),
        vaultPath: vaultB
      })
      expect(settingsMap.get(OBSIDIAN_VAULT_PATH_SETTING_KEY)).toBe(vaultB)

      // If the remembered folder is removed, export seamlessly re-prompts for a valid folder.
      await fs.promises.rm(vaultB, { recursive: true, force: true })
      selectDirectory.mockResolvedValueOnce({ canceled: false, filePaths: [vaultA] })
      const recovered = await service.exportToObsidian('session-1')
      expect(recovered).toEqual({
        status: 'exported',
        filename: 'Weekly Plan Review (3).md',
        filePath: path.join(vaultA, 'Weekly Plan Review (3).md'),
        vaultPath: vaultA
      })
      expect(settingsMap.get(OBSIDIAN_VAULT_PATH_SETTING_KEY)).toBe(vaultA)
    } finally {
      await fs.promises.rm(tempRoot, { recursive: true, force: true })
    }
  })

  it('falls back to the timestamp export filename for reserved or empty Obsidian note titles and bounds UTF-8 length', async () => {
    const tempVault = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'deepchat-obsidian-name-'))
    try {
      const reservedCases = ['CON', 'CON.notes', 'COM¹.draft']
      for (const [index, title] of reservedCases.entries()) {
        const { service } = createFixture({
          title,
          initialVaultPath: tempVault
        })
        const expectedFilename =
          index === 0
            ? 'export_deepchat_2026-07-13_01-02-03.md'
            : `export_deepchat_2026-07-13_01-02-03 (${index + 1}).md`
        const result = await service.exportToObsidian('session-1')
        expect(result).toEqual({
          status: 'exported',
          filename: expectedFilename,
          filePath: path.join(tempVault, expectedFilename),
          vaultPath: tempVault
        })
      }

      // Ordinary dotted titles remain intact.
      const dotted = createFixture({
        title: 'v1.2.0 Release Notes',
        initialVaultPath: tempVault
      })
      const dottedResult = await dotted.service.exportToObsidian('session-1')
      expect(dottedResult).toEqual({
        status: 'exported',
        filename: 'v1.2.0 Release Notes.md',
        filePath: path.join(tempVault, 'v1.2.0 Release Notes.md'),
        vaultPath: tempVault
      })

      // Long multi-byte CJK titles stay within safe filesystem UTF-8 byte limits.
      const longCjk = createFixture({
        title: '界'.repeat(90),
        initialVaultPath: tempVault
      })
      const longResult = await longCjk.service.exportToObsidian('session-1')
      expect(longResult.status).toBe('exported')
      if (longResult.status === 'exported') {
        expect(Buffer.byteLength(longResult.filename, 'utf8')).toBeLessThanOrEqual(203)
        expect(longResult.filename.endsWith('.md')).toBe(true)
      }
    } finally {
      await fs.promises.rm(tempVault, { recursive: true, force: true })
    }
  })

  it('still reports exported when persisting the Obsidian vault setting fails after creating the note', async () => {
    const tempVault = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'deepchat-obsidian-seterr-'))
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    try {
      const { service, settings } = createFixture({
        title: 'Settings Write Failure',
        selectDirectory: vi.fn().mockResolvedValue({ canceled: false, filePaths: [tempVault] })
      })
      settings.set.mockImplementation(() => {
        throw Object.assign(new Error('EACCES: permission denied'), { code: 'EACCES' })
      })

      const result = await service.exportToObsidian('session-1')

      expect(result).toEqual({
        status: 'exported',
        filename: 'Settings Write Failure.md',
        filePath: path.join(tempVault, 'Settings Write Failure.md'),
        vaultPath: tempVault
      })
      expect(
        await fs.promises.readFile(path.join(tempVault, 'Settings Write Failure.md'), 'utf8')
      ).toContain('assistant result')
      expect(warnSpy).toHaveBeenCalledTimes(1)
    } finally {
      warnSpy.mockRestore()
      await fs.promises.rm(tempVault, { recursive: true, force: true })
    }
  })
})

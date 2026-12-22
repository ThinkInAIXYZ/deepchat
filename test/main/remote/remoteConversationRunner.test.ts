import { afterEach, describe, expect, it, vi } from 'vitest'
import crypto from 'node:crypto'
import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { app } from 'electron'
import { RemoteConversationRunner } from '@/remote/conversation/runner'
import type {
  RemoteSessionAssignmentPort,
  RemoteCatalogPort,
  RemoteDesktopPort,
  RemoteSessionLifecyclePort,
  RemoteSessionProjectionPort,
  RemoteSessionTurnPort,
  RemoteWorkspacePort
} from '@/remote/ports'
import type { SessionWithState } from '@shared/types/agent-interface'

const createSession = (overrides: Partial<SessionWithState> = {}): SessionWithState => ({
  id: 'session-1',
  agentId: 'deepchat',
  title: 'Remote Session',
  projectDir: null,
  isPinned: false,
  isDraft: false,
  sessionKind: 'regular',
  createdAt: 1,
  updatedAt: 1,
  status: 'idle',
  providerId: 'openai',
  modelId: 'gpt-5',
  ...overrides
})

type RemoteSessionPorts = {
  lifecycle: RemoteSessionLifecyclePort
  turn: RemoteSessionTurnPort
  assignment: RemoteSessionAssignmentPort
  projection: RemoteSessionProjectionPort
  desktop: RemoteDesktopPort
}

const createRemoteSessionPorts = (
  overrides: {
    lifecycle?: Partial<RemoteSessionLifecyclePort>
    turn?: Partial<RemoteSessionTurnPort>
    assignment?: Partial<RemoteSessionAssignmentPort>
    projection?: Partial<RemoteSessionProjectionPort>
    desktop?: Partial<RemoteDesktopPort>
  } = {}
): RemoteSessionPorts => {
  const assistantMessage = {
    id: 'assistant-default',
    role: 'assistant' as const,
    orderSeq: 1,
    status: 'success',
    content: '[]'
  }
  return {
    lifecycle: {
      createDetachedSession: vi.fn(async () => createSession()),
      ...overrides.lifecycle
    },
    turn: {
      sendMessage: vi.fn(async () => ({ requestId: null, messageId: null })),
      respondToolInteraction: vi.fn(async () => ({})),
      cancelGeneration: vi.fn(async () => undefined),
      ...overrides.turn
    },
    assignment: {
      setSessionModel: vi.fn(async () => createSession()),
      ...overrides.assignment
    },
    projection: {
      getSession: vi.fn(async () => null),
      listSessions: vi.fn(async () => []),
      getMessages: vi.fn().mockResolvedValueOnce([]).mockResolvedValue([assistantMessage]),
      getMessage: vi.fn(async () => null),
      getSearchResults: vi.fn(async () => []),
      ...overrides.projection
    },
    desktop: {
      openSession: vi.fn(async () => false),
      ...overrides.desktop
    }
  }
}

const createCatalog = (overrides: Partial<RemoteCatalogPort> = {}): RemoteCatalogPort => ({
  getAgentType: vi.fn(async (agentId: string) => (agentId === 'acp-agent' ? 'acp' : 'deepchat')),
  listAgents: vi.fn(async () => [
    {
      agentId: 'deepchat',
      agentName: 'DeepChat',
      agentType: 'deepchat'
    },
    {
      agentId: 'acp-agent',
      agentName: 'ACP Agent',
      agentType: 'acp',
      source: 'manual'
    }
  ]),
  listModelProviders: vi.fn(async () => []),
  ...overrides
})

const createWorkspace = (
  defaultProjectPath: string | null = null,
  prepareFile: RemoteWorkspacePort['prepareFile'] = vi.fn(async () => {
    throw new Error('unused')
  })
): RemoteWorkspacePort => ({
  getDefaultProjectPath: vi.fn(() => defaultProjectPath),
  prepareFile
})

const createRunner = (
  deps: ConstructorParameters<typeof RemoteConversationRunner>[0],
  bindingStore: ConstructorParameters<typeof RemoteConversationRunner>[1]
) =>
  new RemoteConversationRunner(deps, {
    getActiveEvent: vi.fn().mockReturnValue(null),
    ...bindingStore
  } as ConstructorParameters<typeof RemoteConversationRunner>[1])

const encryptAes128Ecb = (content: Buffer, key: Buffer): Buffer => {
  const cipher = crypto.createCipheriv('aes-128-ecb', key, null)
  return Buffer.concat([cipher.update(content), cipher.final()])
}

describe('RemoteConversationRunner', () => {
  afterEach(() => {
    vi.unstubAllGlobals()
    vi.mocked(app.getPath).mockImplementation(() => '/mock/path')
  })

  it('skips remote attachments that have no downloadable data', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    const workspace = await fs.mkdtemp(path.join(os.tmpdir(), 'deepchat-remote-runner-'))
    const preparedFile = {
      name: 'note.txt',
      path: path.join(workspace, '.deepchat/remote-assets/telegram/hash/message/note.txt'),
      mimeType: 'text/plain',
      content: 'hello file',
      metadata: {
        fileName: 'note.txt',
        fileSize: 10,
        fileCreated: new Date('2024-01-01T00:00:00Z'),
        fileModified: new Date('2024-01-01T00:00:00Z')
      }
    }
    const session = createSession({
      id: 'session-bound',
      projectDir: workspace
    })
    const sessionPorts = createRemoteSessionPorts({
      projection: {
        getSession: vi.fn().mockResolvedValue(session)
      }
    })
    const fileService = {
      prepareFile: vi.fn(async (filePath: string, mimeType: string) => ({
        ...preparedFile,
        path: filePath,
        mimeType
      }))
    }
    const runner = createRunner(
      {
        catalog: createCatalog(),
        workspace: createWorkspace(null, fileService.prepareFile),
        ...sessionPorts,
        resolveDefaultAgentId: vi.fn().mockResolvedValue('deepchat')
      },
      {
        getBinding: vi.fn().mockReturnValue({
          sessionId: 'session-bound',
          updatedAt: 1
        }),
        clearBinding: vi.fn(),
        clearActiveEvent: vi.fn(),
        rememberActiveEvent: vi.fn()
      } as any
    )

    try {
      await runner.sendInput('telegram:100:0', {
        text: 'read this',
        sourceMessageId: 'telegram-message-2',
        attachments: [
          {
            id: 'failed-file',
            filename: 'failed.txt',
            mediaType: 'text/plain',
            failedDownload: true
          },
          {
            id: 'empty-file',
            filename: 'empty.txt',
            mediaType: 'text/plain'
          },
          {
            id: 'file-1',
            filename: 'note.txt',
            mediaType: 'text/plain',
            data: Buffer.from('hello file').toString('base64')
          }
        ]
      })

      expect(fileService.prepareFile).toHaveBeenCalledTimes(1)
      const preparedPath = fileService.prepareFile.mock.calls[0][0] as string
      expect(preparedPath).toContain('telegram-message-2')
      expect(path.basename(preparedPath)).toBe('note-1.txt')
      await expect(fs.readFile(preparedPath, 'utf8')).resolves.toBe('hello file')
      expect(sessionPorts.turn.sendMessage).toHaveBeenCalledWith('session-bound', {
        text: 'read this',
        files: [
          expect.objectContaining({
            name: 'note.txt',
            path: preparedPath,
            size: 10,
            metadata: expect.objectContaining({
              fileName: 'note.txt',
              fileSize: 10
            })
          })
        ]
      })
      expect(warnSpy).toHaveBeenCalledTimes(2)
    } finally {
      warnSpy.mockRestore()
    }
  })

  it('downloads and decrypts inbound encrypted remote media before sending', async () => {
    const workspace = await fs.mkdtemp(path.join(os.tmpdir(), 'deepchat-remote-runner-'))
    const plainContent = Buffer.from('weixin image bytes')
    const key = Buffer.from('00112233445566778899aabbccddeeff', 'hex')
    const encryptedContent = encryptAes128Ecb(plainContent, key)
    const fetchMock = vi.fn(async () => ({
      ok: true,
      arrayBuffer: async () =>
        encryptedContent.buffer.slice(
          encryptedContent.byteOffset,
          encryptedContent.byteOffset + encryptedContent.byteLength
        )
    }))
    vi.stubGlobal('fetch', fetchMock)

    const preparedFile = {
      name: 'image-1.png',
      path: path.join(workspace, '.deepchat/remote-assets/weixin-ilink/hash/message/image-1.png'),
      mimeType: 'image/png',
      content: '',
      metadata: {
        fileName: 'image-1.png',
        fileSize: plainContent.length,
        fileCreated: new Date('2024-01-01T00:00:00Z'),
        fileModified: new Date('2024-01-01T00:00:00Z')
      }
    }
    const session = createSession({
      id: 'session-bound',
      projectDir: workspace
    })
    const sessionPorts = createRemoteSessionPorts({
      projection: {
        getSession: vi.fn().mockResolvedValue(session)
      }
    })
    const fileService = {
      prepareFile: vi.fn(async (filePath: string, mimeType: string) => ({
        ...preparedFile,
        path: filePath,
        mimeType
      }))
    }
    const runner = createRunner(
      {
        catalog: createCatalog(),
        workspace: createWorkspace(null, fileService.prepareFile),
        ...sessionPorts,
        resolveDefaultAgentId: vi.fn().mockResolvedValue('deepchat')
      },
      {
        getBinding: vi.fn().mockReturnValue({
          sessionId: 'session-bound',
          updatedAt: 1
        }),
        clearBinding: vi.fn(),
        clearActiveEvent: vi.fn(),
        rememberActiveEvent: vi.fn()
      } as any
    )

    await runner.sendInput('weixin-ilink:account:user', {
      text: 'read this image',
      sourceMessageId: 'weixin-message-1',
      attachments: [
        {
          id: 'image-1',
          filename: 'image-1.png',
          mediaType: 'image/png',
          encryptedMedia: {
            encryptedQueryParam: 'encrypted query',
            aesKey: key.toString('hex'),
            aesKeyEncoding: 'hex',
            cdnBaseUrl: 'https://novac2c.cdn.weixin.qq.com/c2c'
          },
          resourceType: 'image'
        }
      ]
    })

    const preparedPath = fileService.prepareFile.mock.calls[0][0] as string
    expect(fetchMock).toHaveBeenCalledWith(
      'https://novac2c.cdn.weixin.qq.com/c2c/download?encrypted_query_param=encrypted%20query',
      {
        signal: expect.any(AbortSignal)
      }
    )
    await expect(fs.readFile(preparedPath)).resolves.toEqual(plainContent)
    expect(sessionPorts.turn.sendMessage).toHaveBeenCalledWith('session-bound', {
      text: 'read this image',
      files: [
        expect.objectContaining({
          name: 'image-1.png',
          path: preparedPath,
          size: plainContent.byteLength,
          metadata: expect.objectContaining({
            fileName: 'image-1.png',
            fileSize: plainContent.byteLength
          })
        })
      ]
    })
  })

  it('persists generated remote images from cached and base64 sources', async () => {
    const workspace = await fs.mkdtemp(path.join(os.tmpdir(), 'deepchat-remote-images-'))
    const userData = await fs.mkdtemp(path.join(os.tmpdir(), 'deepchat-user-data-'))
    const cacheDir = path.join(userData, 'images')
    await fs.mkdir(cacheDir, { recursive: true })

    const cachedImage = Buffer.from('cached generated image')
    const dataUrlImage = Buffer.from('data url generated image')
    const rawBase64Image = Buffer.from('raw base64 generated image')
    const screenshotImage = Buffer.from('cached screenshot image')
    const toolOutputImage = Buffer.from('tool output image')
    await fs.writeFile(path.join(cacheDir, 'generated.png'), cachedImage)
    await fs.writeFile(path.join(cacheDir, 'screenshot.png'), screenshotImage)
    vi.mocked(app.getPath).mockImplementation((name: string) =>
      name === 'userData' ? userData : '/mock/path'
    )

    const assistantMessage = {
      id: 'assistant-images',
      role: 'assistant',
      orderSeq: 2,
      status: 'success',
      content: JSON.stringify([
        {
          type: 'image',
          status: 'success',
          timestamp: 1,
          image_data: {
            data: 'imgcache://generated.png',
            mimeType: 'image/png'
          }
        },
        {
          type: 'image',
          status: 'success',
          timestamp: 2,
          image_data: {
            data: `data:image/jpeg;base64,${dataUrlImage.toString('base64')}`,
            mimeType: 'image/png'
          }
        },
        {
          type: 'image',
          status: 'success',
          timestamp: 3,
          image_data: {
            data: rawBase64Image.toString('base64'),
            mimeType: 'image/webp'
          }
        },
        {
          type: 'tool_call',
          content: '',
          status: 'success',
          timestamp: 4,
          tool_call: {
            id: 'tool-screenshot',
            name: 'cdp_send',
            params: JSON.stringify({ method: 'Page.captureScreenshot' }),
            response: JSON.stringify({ data: 'omitted from text' }),
            imagePreviews: [
              {
                id: 'screenshot-1',
                data: 'imgcache://screenshot.png',
                mimeType: 'image/png',
                title: 'Page.captureScreenshot',
                source: 'screenshot'
              },
              {
                id: 'tool-output-1',
                data: `data:image/png;base64,${toolOutputImage.toString('base64')}`,
                mimeType: 'image/png',
                source: 'tool_output'
              },
              {
                id: 'metadata-only',
                mimeType: 'image/png',
                source: 'tool_output'
              }
            ]
          },
          extra: {
            toolCallArgsComplete: true
          }
        },
        {
          type: 'image',
          content: '',
          status: 'success',
          timestamp: 5,
          image_data: {
            data: 'imgcache://screenshot.png',
            mimeType: 'image/png'
          },
          extra: {
            toolCallId: 'tool-screenshot',
            toolName: 'cdp_send',
            toolImagePreviewId: 'screenshot-1',
            toolImagePreviewSource: 'screenshot',
            toolImagePreviewTitle: 'Page.captureScreenshot'
          }
        }
      ])
    }
    const session = createSession({
      id: 'session-bound',
      projectDir: workspace
    })
    const sessionPorts = createRemoteSessionPorts({
      projection: {
        getSession: vi.fn().mockResolvedValue(session),
        getMessages: vi.fn().mockResolvedValueOnce([]).mockResolvedValue([assistantMessage]),
        getMessage: vi.fn().mockResolvedValue(assistantMessage)
      }
    })
    const runner = createRunner(
      {
        catalog: createCatalog(),
        workspace: createWorkspace(),
        ...sessionPorts,
        resolveDefaultAgentId: vi.fn().mockResolvedValue('deepchat')
      },
      {
        getBinding: vi.fn().mockReturnValue({
          sessionId: 'session-bound',
          updatedAt: 1
        }),
        clearBinding: vi.fn(),
        clearActiveEvent: vi.fn(),
        rememberActiveEvent: vi.fn()
      } as any
    )

    const execution = await runner.sendText('weixin-ilink:account:user', 'draw a sunset')
    const snapshot = await execution.getSnapshot()

    expect(snapshot.generatedImages).toEqual([
      expect.objectContaining({
        key: 'assistant-images:0:image',
        mimeType: 'image/png',
        filename: 'generated-1.png'
      }),
      expect.objectContaining({
        key: 'assistant-images:1:image',
        mimeType: 'image/jpeg',
        filename: 'generated-2.jpg'
      }),
      expect.objectContaining({
        key: 'assistant-images:2:image',
        mimeType: 'image/webp',
        filename: 'generated-3.webp'
      }),
      expect.objectContaining({
        key: 'assistant-images:3:toolResultImage:1',
        mimeType: 'image/png',
        filename: 'tool_output-4-2.png'
      }),
      expect.objectContaining({
        key: 'assistant-images:4:image',
        mimeType: 'image/png',
        filename: 'screenshot-5.png'
      })
    ])
    await expect(fs.readFile(snapshot.generatedImages![0].path)).resolves.toEqual(cachedImage)
    await expect(fs.readFile(snapshot.generatedImages![1].path)).resolves.toEqual(dataUrlImage)
    await expect(fs.readFile(snapshot.generatedImages![2].path)).resolves.toEqual(rawBase64Image)
    await expect(fs.readFile(snapshot.generatedImages![3].path)).resolves.toEqual(toolOutputImage)
    await expect(fs.readFile(snapshot.generatedImages![4].path)).resolves.toEqual(screenshotImage)
    expect(snapshot.finalText).toBe('')
  })

  it('lists recent sessions for the currently bound agent before falling back to default agent', async () => {
    const sessionPorts = createRemoteSessionPorts({
      projection: {
        getSession: vi.fn().mockResolvedValue(
          createSession({
            id: 'session-bound',
            agentId: 'deepchat-bound'
          })
        ),
        listSessions: vi.fn().mockResolvedValue([
          createSession({
            id: 'session-a',
            agentId: 'deepchat-bound',
            updatedAt: 5
          }),
          createSession({
            id: 'session-b',
            agentId: 'deepchat-bound',
            updatedAt: 10
          })
        ])
      }
    })
    const bindingStore = {
      getBinding: vi.fn().mockReturnValue({
        sessionId: 'session-bound',
        updatedAt: 1
      }),
      rememberSessionSnapshot: vi.fn()
    }
    const runner = createRunner(
      {
        catalog: createCatalog(),
        workspace: createWorkspace(),
        ...sessionPorts,
        resolveDefaultAgentId: vi.fn().mockResolvedValue('deepchat-default')
      },
      bindingStore as any
    )

    const sessions = await runner.listSessions('telegram:100:0')

    expect(sessionPorts.projection.listSessions).toHaveBeenCalledWith({
      agentId: 'deepchat-bound'
    })
    expect(sessions.map((session) => session.id)).toEqual(['session-b', 'session-a'])
    expect(bindingStore.rememberSessionSnapshot).toHaveBeenCalledWith('telegram:100:0', [
      'session-b',
      'session-a'
    ])
  })

  it('reports the bound active event as the remote generation status', async () => {
    const session = createSession({ status: 'generating' })
    const getBinding = vi
      .fn()
      .mockReturnValueOnce(null)
      .mockReturnValue({ sessionId: 'session-1', updatedAt: 1 })
    const runner = createRunner(
      {
        catalog: createCatalog(),
        workspace: createWorkspace(),
        ...createRemoteSessionPorts({
          projection: {
            getSession: vi.fn().mockResolvedValue(session)
          }
        }),
        resolveDefaultAgentId: vi.fn()
      },
      {
        getBinding,
        getActiveEvent: vi.fn().mockReturnValue('bound-event')
      } as any
    )

    await expect(runner.getStatus('telegram:100:0')).resolves.toEqual({
      session: null,
      activeEventId: null,
      isGenerating: false,
      pendingInteraction: null
    })
    await expect(runner.getStatus('telegram:100:0')).resolves.toEqual({
      session,
      activeEventId: 'bound-event',
      isGenerating: true,
      pendingInteraction: null
    })
  })

  it('does not fall back to the previous active assistant event while waiting for a new reply', async () => {
    vi.useFakeTimers()

    const session = createSession({
      id: 'session-legacy',
      agentId: 'deepchat-legacy',
      status: 'idle'
    })
    const oldAssistantMessage = {
      id: 'msg-old',
      role: 'assistant',
      content: 'old reply',
      status: 'success',
      orderSeq: 2
    }

    const sessionPorts = createRemoteSessionPorts({
      projection: {
        getSession: vi.fn().mockResolvedValue(session),
        getMessages: vi
          .fn()
          .mockResolvedValueOnce([
            {
              id: 'user-1',
              role: 'user',
              content: 'hello',
              status: 'success',
              orderSeq: 1
            }
          ])
          .mockResolvedValue([oldAssistantMessage])
      }
    })
    const bindingStore = {
      getBinding: vi.fn().mockReturnValue({
        sessionId: 'session-legacy',
        updatedAt: 1
      }),
      clearBinding: vi.fn(),
      clearActiveEvent: vi.fn(),
      rememberActiveEvent: vi.fn(),
      setBinding: vi.fn(),
      getActiveEvent: vi.fn().mockReturnValue('msg-old')
    }
    const runner = createRunner(
      {
        catalog: createCatalog(),
        workspace: createWorkspace(),
        ...sessionPorts,
        resolveDefaultAgentId: vi.fn().mockResolvedValue('deepchat-legacy')
      },
      bindingStore as any
    )

    const executionPromise = runner.sendText('telegram:100:0', 'hello again')
    await vi.advanceTimersByTimeAsync(1000)
    const execution = await executionPromise

    expect(execution.eventId).toBeNull()
    expect(bindingStore.rememberActiveEvent).not.toHaveBeenCalledWith('telegram:100:0', 'msg-old')

    const snapshot = await execution.getSnapshot()

    expect(snapshot).toEqual({
      messageId: null,
      text: 'No assistant response was produced.',
      traceText: '',
      deliverySegments: [],
      statusText: '',
      finalText: 'No assistant response was produced.',
      draftText: '',
      renderBlocks: [],
      fullText: 'No assistant response was produced.',
      completed: true,
      pendingInteraction: null
    })

    vi.useRealTimers()
  })

  it('falls back to an empty stored-search result when projection lookup fails', async () => {
    const searchError = new Error('search store unavailable')
    const getSearchResults = vi.fn().mockRejectedValue(searchError)
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    const runner = createRunner(
      {
        catalog: createCatalog(),
        workspace: createWorkspace(),
        ...createRemoteSessionPorts({
          projection: {
            getSession: vi.fn().mockResolvedValue(createSession()),
            getMessage: vi.fn().mockResolvedValue({
              id: 'assistant-search',
              role: 'assistant',
              orderSeq: 2,
              status: 'success',
              content: JSON.stringify([
                {
                  id: 'search-1',
                  type: 'search',
                  content: '',
                  status: 'success',
                  timestamp: 1,
                  extra: { searchId: 'stored-search', label: 'web_search' }
                }
              ])
            }),
            getSearchResults
          }
        }),
        resolveDefaultAgentId: vi.fn()
      },
      {
        rememberActiveEvent: vi.fn(),
        clearActiveEvent: vi.fn()
      } as any
    )

    const snapshot = await (runner as any).getConversationSnapshot('telegram:100:0', 'session-1', {
      afterOrderSeq: 0,
      preferredMessageId: 'assistant-search',
      ignoreMessageId: null
    })

    expect(getSearchResults).toHaveBeenCalledWith('assistant-search', 'stored-search')
    expect(snapshot.renderBlocks).toEqual([
      expect.objectContaining({
        kind: 'search',
        text: expect.stringContaining('No stored search results were found.')
      })
    ])
    expect(snapshot.completed).toBe(true)
    expect(warn).toHaveBeenCalledWith(
      '[RemoteConversationRunner] Failed to load search results:',
      expect.objectContaining({ error: searchError })
    )
    warn.mockRestore()
  })

  it('creates a follow-up execution after responding to a pending interaction', async () => {
    const getMessage = vi.fn().mockResolvedValue({
      id: 'assistant-2',
      role: 'assistant',
      orderSeq: 5,
      status: 'success',
      content: JSON.stringify([
        {
          type: 'content',
          content: 'Push completed.',
          status: 'success',
          timestamp: 2
        }
      ])
    })
    const pendingMessages = [
      {
        id: 'assistant-2',
        role: 'assistant',
        orderSeq: 5,
        content: JSON.stringify([
          {
            type: 'action',
            action_type: 'tool_call_permission',
            content: 'Permission requested',
            status: 'pending',
            timestamp: 1,
            tool_call: {
              id: 'tool-2',
              name: 'shell_command',
              params: '{"command":"git push"}'
            },
            extra: {
              needsUserAction: true,
              permissionType: 'command',
              permissionRequest: JSON.stringify({
                permissionType: 'command',
                description: 'Run git push',
                command: 'git push'
              })
            }
          }
        ])
      }
    ]
    const sessionPorts = createRemoteSessionPorts({
      projection: {
        getSession: vi.fn().mockResolvedValue(createSession()),
        getMessages: vi
          .fn()
          .mockResolvedValueOnce(pendingMessages)
          .mockResolvedValueOnce(pendingMessages)
          .mockResolvedValueOnce(pendingMessages)
          .mockResolvedValue([
            {
              id: 'assistant-2',
              role: 'assistant',
              orderSeq: 5,
              status: 'success',
              content: JSON.stringify([
                {
                  type: 'content',
                  content: 'Push completed.',
                  status: 'success',
                  timestamp: 2
                }
              ])
            }
          ]),
        getMessage
      },
      turn: {
        respondToolInteraction: vi.fn().mockResolvedValue({
          resumed: true,
          waitingForUserMessage: false
        })
      }
    })
    const bindingStore = {
      getBinding: vi.fn().mockReturnValue({
        sessionId: 'session-1',
        updatedAt: 1
      }),
      clearActiveEvent: vi.fn(),
      rememberActiveEvent: vi.fn()
    }
    const runner = createRunner(
      {
        catalog: createCatalog(),
        workspace: createWorkspace(),
        ...sessionPorts,
        resolveDefaultAgentId: vi.fn().mockResolvedValue('deepchat')
      },
      bindingStore as any
    )

    const pending = await runner.getPendingInteraction('telegram:100:0')
    if (!pending) throw new Error('Missing pending interaction')
    const decision = { kind: 'permission', granted: true } as const
    await expect(
      runner.respondToPendingInteraction('telegram:100:0', decision, {
        ...pending,
        toolCallId: 'expired'
      })
    ).rejects.toThrow(/changed/)
    expect(sessionPorts.turn.respondToolInteraction).not.toHaveBeenCalled()
    const response = await runner.respondToPendingInteraction('telegram:100:0', decision, pending)

    expect(sessionPorts.turn.respondToolInteraction).toHaveBeenCalledWith(
      'session-1',
      'assistant-2',
      'tool-2',
      {
        kind: 'permission',
        granted: true
      }
    )
    expect(response.waitingForUserMessage).toBe(false)

    const snapshot = await response.execution?.getSnapshot()
    expect(snapshot).toEqual({
      messageId: 'assistant-2',
      text: 'Push completed.',
      traceText: '',
      deliverySegments: [
        {
          key: 'assistant-2:0:answer',
          kind: 'answer',
          text: 'Push completed.',
          sourceMessageId: 'assistant-2'
        }
      ],
      statusText: 'Running: writing...',
      finalText: 'Push completed.',
      draftText: '',
      renderBlocks: [
        expect.objectContaining({
          kind: 'answer',
          text: '[Answer]\nPush completed.'
        })
      ],
      fullText: '[Answer]\nPush completed.',
      completed: true,
      pendingInteraction: null
    })
  })

  it('switches the channel default agent and starts a new session', async () => {
    const setChannelDefaultAgentId = vi.fn()
    const createDetachedSession = vi
      .fn()
      .mockResolvedValue(createSession({ id: 'session-new', agentId: 'codex' }))
    const catalog = createCatalog({
      listAgents: vi.fn().mockResolvedValue([
        { agentId: 'deepchat', agentName: 'DeepChat', agentType: 'deepchat' },
        { agentId: 'codex', agentName: 'Codex', agentType: 'deepchat' }
      ])
    })
    const runner = createRunner(
      {
        catalog,
        workspace: createWorkspace(),
        ...createRemoteSessionPorts({ lifecycle: { createDetachedSession } }),
        resolveDefaultAgentId: vi.fn().mockResolvedValue('codex')
      },
      {
        setBinding: vi.fn(),
        setChannelDefaultAgentId,
        getTelegramDefaultWorkdir: vi.fn().mockReturnValue('')
      } as any
    )

    const result = await runner.setChannelDefaultAgent('telegram:100:0', 'codex')

    expect(setChannelDefaultAgentId).toHaveBeenCalledWith('telegram:100:0', 'codex')
    expect(createDetachedSession).toHaveBeenCalled()
    expect(result.session.agentId).toBe('codex')
    expect(result.agent.agentId).toBe('codex')
  })

  it('ignores dim compaction indicator rows when selecting and polling remote assistant replies', async () => {
    const existingSession = createSession({ id: 'session-1', status: 'idle' })
    const userMessage = {
      id: 'user-1',
      role: 'user' as const,
      orderSeq: 1,
      status: 'sent',
      content: '{"text":"Summarize status"}',
      metadata: '{}'
    }
    const compactionRow = {
      id: 'dim:native:main:compaction:10',
      role: 'assistant' as const,
      orderSeq: 3,
      status: 'sent',
      content: JSON.stringify([
        {
          type: 'content',
          content: 'Conversation context compacted.',
          status: 'success',
          timestamp: 3
        }
      ]),
      metadata: JSON.stringify({
        messageType: 'compaction',
        compactionStatus: 'compacted'
      })
    }
    const realAssistantReply = {
      id: 'dim:native:main:turn:t1:assistant',
      role: 'assistant' as const,
      orderSeq: 2,
      status: 'sent',
      content: JSON.stringify([
        {
          type: 'content',
          content: 'Actual remote reply.',
          status: 'success',
          timestamp: 4
        }
      ]),
      metadata: '{}'
    }

    // Event order: before submission -> empty; on first poll after turn/start + compaction ->
    // compaction row has higher orderSeq than real reply; next poll -> real reply is present too.
    const getMessages = vi
      .fn()
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([userMessage, compactionRow])
      .mockResolvedValue([userMessage, realAssistantReply, compactionRow])

    const getMessage = vi.fn(async (id: string) =>
      id === realAssistantReply.id
        ? realAssistantReply
        : id === compactionRow.id
          ? compactionRow
          : null
    )

    const sessionPorts = createRemoteSessionPorts({
      turn: {
        sendMessage: vi.fn(async () => ({ requestId: null, messageId: null }))
      },
      projection: {
        getSession: vi.fn(async () => existingSession),
        getMessages,
        getMessage
      }
    })
    const rememberActiveEvent = vi.fn()
    const runner = createRunner(
      {
        catalog: createCatalog(),
        workspace: createWorkspace(),
        ...sessionPorts,
        resolveDefaultAgentId: vi.fn().mockResolvedValue('deepchat')
      },
      {
        getBinding: vi.fn().mockReturnValue({ sessionId: 'session-1' }),
        setBinding: vi.fn(),
        rememberActiveEvent,
        clearActiveEvent: vi.fn(),
        getTelegramDefaultWorkdir: vi.fn().mockReturnValue('')
      } as any
    )

    const execution = await runner.sendText('telegram:100:0', 'Summarize status')
    const snapshot = await execution.getSnapshot()

    expect(rememberActiveEvent).toHaveBeenCalledWith('telegram:100:0', realAssistantReply.id)
    expect(rememberActiveEvent).not.toHaveBeenCalledWith('telegram:100:0', compactionRow.id)
    expect(snapshot.messageId).toBe(realAssistantReply.id)
    expect(snapshot.finalText).toBe('Actual remote reply.')
    expect(snapshot.finalText).not.toContain('Conversation context compacted.')
  })
})

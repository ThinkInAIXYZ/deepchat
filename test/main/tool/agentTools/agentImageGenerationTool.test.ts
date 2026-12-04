import { beforeEach, describe, expect, it, vi } from 'vitest'
import os from 'os'
import { AgentToolManager } from '@/tool/agentTools/agentToolManager'
import { IMAGE_GENERATE_TOOL_NAME } from '@/tool/agentTools/agentImageGenerationTool'
import { ApiEndpointType, ModelType } from '@shared/model'
import { createAgentToolDependencies } from './agentToolDependencies'
import { CommandPermissionService } from '@/tool/permission'

vi.mock('electron', () => ({
  app: {
    getPath: () => os.tmpdir()
  },
  nativeImage: {
    createFromPath: () => ({
      getSize: () => ({ width: 128, height: 96 })
    })
  }
}))

describe('Agent image generation tool', () => {
  let providerSettings: any
  let generateImageStandalone: ReturnType<typeof vi.fn>
  let resolveConversationSessionInfo: ReturnType<typeof vi.fn>
  let manager: AgentToolManager

  const buildManager = (cacheImage?: (data: string) => Promise<string>) =>
    new AgentToolManager({
      skillSettings: { isEnabled: () => false } as any,
      settings: { get: vi.fn() },
      commandPermissionHandler: new CommandPermissionService(),
      agentWorkspacePath: null,
      providerSettings,
      agentSettings: providerSettings,
      dependencies: createAgentToolDependencies({
        resolveConversationWorkdir: vi.fn().mockResolvedValue(null),
        resolveConversationSessionInfo,
        skillService: {
          getActiveSkills: vi.fn().mockResolvedValue([]),
          getActiveSkillsAllowedTools: vi.fn().mockResolvedValue([]),
          listSkillScripts: vi.fn().mockResolvedValue([]),
          getSkillExtension: vi.fn()
        } as any,
        browser: {
          getToolDefinitions: vi.fn().mockReturnValue([]),
          callTool: vi.fn()
        },
        fileService: {
          getMimeType: vi.fn(),
          prepareFileCompletely: vi.fn()
        },
        providerRuntime: {
          executeWithRateLimit: vi.fn().mockResolvedValue(undefined),
          generateCompletionStandalone: vi.fn(),
          generateImageStandalone
        },
        createSettingsWindow: vi.fn(),
        sendToWindow: vi.fn().mockReturnValue(true),
        getApprovedFilePaths: vi.fn().mockReturnValue([]),
        consumeSettingsApproval: vi.fn().mockReturnValue(false),
        ...(cacheImage ? { cacheImage } : {})
      })
    })

  beforeEach(() => {
    vi.clearAllMocks()
    generateImageStandalone = vi.fn()
    resolveConversationSessionInfo = vi.fn().mockResolvedValue({
      agentId: 'deepchat',
      agentType: 'deepchat'
    })
    providerSettings = {
      resolveDeepChatAgentConfig: vi.fn().mockResolvedValue({
        imageGenerationModel: { providerId: 'openai', modelId: 'gpt-image-1' }
      }),
      getModelConfig: vi.fn().mockReturnValue({
        type: ModelType.ImageGeneration,
        apiEndpoint: ApiEndpointType.Image,
        vision: false,
        functionCall: false,
        reasoning: false,
        maxTokens: 1024,
        contextLength: 4096
      })
    }
    manager = buildManager()
  })

  it('only shows image_generate in a session with an image generation model', async () => {
    let defs = await manager.getAllToolDefinitions({
      chatMode: 'agent',
      supportsVision: false,
      agentWorkspacePath: null,
      conversationId: 'conv-1'
    })

    expect(defs.some((tool) => tool.function.name === IMAGE_GENERATE_TOOL_NAME)).toBe(true)

    providerSettings.resolveDeepChatAgentConfig.mockResolvedValueOnce({})
    defs = await manager.getAllToolDefinitions({
      chatMode: 'agent',
      supportsVision: false,
      agentWorkspacePath: null,
      conversationId: 'conv-2'
    })

    expect(defs.some((tool) => tool.function.name === IMAGE_GENERATE_TOOL_NAME)).toBe(false)
  })

  it.each(['aGVsbG8=', 'DATA:IMAGE/PNG;BASE64,aGVsbG8='])(
    'caches generated image data without corrupting %s',
    async (data) => {
      const cacheImage = vi.fn().mockResolvedValue('imgcache://cached.png')
      manager = buildManager(cacheImage)
      generateImageStandalone.mockResolvedValue({
        providerId: 'openai',
        modelId: 'gpt-image-1',
        images: [{ data, mimeType: 'image/png' }]
      })

      const result = (await manager.callTool(
        IMAGE_GENERATE_TOOL_NAME,
        { prompt: 'A warm sunset over the ocean' },
        'conv-1'
      )) as any

      expect(cacheImage).toHaveBeenCalledWith(
        data.includes(':') ? data : `data:image/png;base64,${data}`,
        {
          signal: undefined,
          allowPrivateNetwork: false
        }
      )
      expect(result.rawData.imagePreviews).toEqual([
        {
          id: 'generated-image-1',
          data: 'imgcache://cached.png',
          mimeType: 'image/png',
          title: 'Generated image 1',
          source: 'tool_output'
        }
      ])
      expect(result.rawData.toolResult.ok).toBe(true)
    }
  )

  it.each(['data:image/png;base64,', 'DATA:IMAGE/PNG;BASE64,'])(
    'rejects oversized encoded payloads with prefix %s',
    async (prefix) => {
      manager = buildManager(vi.fn(async (data: string) => data))
      // Encoded character length is just above the 2 MiB limit while the decoded payload is only
      // ~1.5 MiB — the limit is enforced on the encoded base64 payload, not decoded byte size.
      const payload = 'A'.repeat(2 * 1024 * 1024 + 1)
      generateImageStandalone.mockResolvedValue({
        providerId: 'openai',
        modelId: 'gpt-image-1',
        images: [{ data: `${prefix}${payload}`, mimeType: 'image/png' }]
      })

      const result = (await manager.callTool(
        IMAGE_GENERATE_TOOL_NAME,
        { prompt: 'A warm sunset over the ocean' },
        'conv-1'
      )) as any

      expect(result.rawData.isError).toBe(true)
      expect(result.rawData.toolResult.error).toMatchObject({
        code: 'IMAGE_GENERATION_FAILED',
        recoverable: true
      })
    }
  )

  it.each(['reject', 'pending', 'resolve'])(
    'fails promptly when an aborted cache write would %s',
    async (outcome) => {
      const controller = new AbortController()
      const cacheImage = vi.fn(async () => {
        controller.abort()
        if (outcome === 'pending') return new Promise<string>(() => {})
        if (outcome === 'resolve') return 'imgcache://late.png'
        throw new DOMException('The operation was aborted.', 'AbortError')
      })
      manager = buildManager(cacheImage)
      generateImageStandalone.mockResolvedValue({
        providerId: 'openai',
        modelId: 'gpt-image-1',
        images: [{ data: 'aGVsbG8=', mimeType: 'image/png' }]
      })

      const result = (await manager.callTool(
        IMAGE_GENERATE_TOOL_NAME,
        { prompt: 'A warm sunset over the ocean' },
        'conv-1',
        { signal: controller.signal }
      )) as any

      expect(cacheImage).toHaveBeenCalledWith('data:image/png;base64,aGVsbG8=', {
        signal: controller.signal,
        allowPrivateNetwork: false
      })
      expect(result.rawData.isError).toBe(true)
      expect(result.rawData.toolResult.error).toMatchObject({
        code: 'IMAGE_GENERATION_FAILED',
        recoverable: true
      })
    }
  )
})

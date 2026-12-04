import { mkdtemp, readdir, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  imagesGenerateRoute,
  modelsInvokeRoute,
  speechGenerateRoute,
  videosGenerateRoute,
  type ModelInvokeEvent
} from '@shared/contracts/routes'
import { ModelType } from '@shared/model'
import type { LLMCoreStreamEvent } from '@shared/types/core/llm-events'
import type { MODEL_META, ModelConfig } from '@shared/types/provider'
import { CliComputeService, type CliComputeServiceOptions } from '@/cli/computeService'
import { ArtifactSpool } from '@/cli/artifactSpool'
import type { CliRouteCaller } from '@/routes/routeRegistry'
import { ProviderHttpError } from '@/provider/providerFailure'

const mediaSpools: ArtifactSpool[] = []
const temporaryDirectories: string[] = []

const provider = {
  id: 'provider-1',
  name: 'Provider One',
  apiType: 'openai-compatible',
  apiKey: 'secret-key',
  baseUrl: 'https://private.example',
  enable: true,
  custom: true
}

const model: MODEL_META = {
  id: 'model-1',
  name: 'Model One',
  group: 'default',
  providerId: provider.id,
  type: ModelType.Chat
}

const modelConfig: ModelConfig = {
  maxTokens: 4_096,
  contextLength: 32_768,
  temperature: 0.7,
  vision: false,
  functionCall: true,
  reasoning: true,
  type: ModelType.Chat
}

const caller: CliRouteCaller = {
  kind: 'cli',
  principal: 'human',
  connectionId: 'connection-1',
  scopes: ['models:invoke', 'media:generate']
}

afterEach(async () => {
  await Promise.allSettled(mediaSpools.splice(0).map((spool) => spool.close()))
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) => rm(directory, { recursive: true }))
  )
})

async function* streamEvents(
  events: readonly LLMCoreStreamEvent[]
): AsyncGenerator<LLMCoreStreamEvent> {
  for (const event of events) yield event
}

function createService(
  events: readonly LLMCoreStreamEvent[],
  options: {
    now?: () => number
    providerRuntime?: Partial<CliComputeServiceOptions['providerRuntime']>
  } = {}
) {
  const providerSettings: CliComputeServiceOptions['providerSettings'] = {
    getProviders: vi.fn(() => [provider]),
    getProviderById: vi.fn(() => provider),
    getProviderModels: vi.fn(() => [model]),
    getCustomModels: vi.fn(() => []),
    getBatchModelStatus: vi.fn(() => ({ [model.id]: true })),
    getModelStatus: vi.fn(() => true),
    isKnownModel: vi.fn(() => true),
    getModelConfig: vi.fn(() => modelConfig)
  }
  const providerRuntime: CliComputeServiceOptions['providerRuntime'] = {
    executeWithRateLimit: vi.fn(async () => undefined),
    streamChat: vi.fn(() => streamEvents(events)),
    ...options.providerRuntime
  }
  const log = { warn: vi.fn() }
  return {
    service: new CliComputeService({
      providerSettings,
      providerRuntime,
      log,
      now: options.now ?? (() => 100)
    }),
    providerSettings,
    providerRuntime,
    log
  }
}

async function createMediaService(
  type: ModelType,
  overrides: Partial<CliComputeServiceOptions['providerRuntime']> = {}
) {
  const root = await mkdtemp(path.join(os.tmpdir(), 'deepchat-cli-compute-'))
  temporaryDirectories.push(root)
  const artifactDirectory = path.join(root, 'artifacts')
  const mediaCacheDirectory = path.join(root, 'images')
  const artifactSpool = new ArtifactSpool({ directory: artifactDirectory })
  mediaSpools.push(artifactSpool)
  const mediaModel = { ...model, id: `${type}-model`, type }
  const mediaConfig = { ...modelConfig, type }
  const providerSettings: CliComputeServiceOptions['providerSettings'] = {
    getProviders: vi.fn(() => [provider]),
    getProviderById: vi.fn(() => provider),
    getProviderModels: vi.fn(() => [mediaModel]),
    getCustomModels: vi.fn(() => []),
    getBatchModelStatus: vi.fn(() => ({ [mediaModel.id]: true })),
    getModelStatus: vi.fn(() => true),
    isKnownModel: vi.fn(() => true),
    getModelConfig: vi.fn(() => mediaConfig)
  }
  const providerRuntime: CliComputeServiceOptions['providerRuntime'] = {
    executeWithRateLimit: vi.fn(async () => undefined),
    streamChat: vi.fn(() => streamEvents([])),
    generateImageStandalone: vi.fn(async (providerId, _prompt, modelId) => ({
      providerId,
      modelId,
      images: [{ data: 'aW1hZ2U=', mimeType: 'image/png' }]
    })),
    generateVideoStandalone: vi.fn(async (providerId, _prompt, modelId) => ({
      providerId,
      modelId,
      videos: [{ data: 'dmlkZW8=', mimeType: 'video/mp4' }]
    })),
    generateSpeechStandalone: vi.fn(async (providerId, _text, modelId) => ({
      providerId,
      modelId,
      audio: { data: 'YXVkaW8=', mimeType: 'audio/mpeg' }
    })),
    ...overrides
  }
  const log = { warn: vi.fn() }
  return {
    service: new CliComputeService({
      providerSettings,
      providerRuntime,
      artifactSpool,
      mediaCacheDirectory,
      log,
      now: () => 100
    }),
    artifactSpool,
    artifactDirectory,
    mediaModel,
    providerRuntime,
    log
  }
}

async function collectArtifact(spool: ArtifactSpool, id: string): Promise<Buffer> {
  const opened = await spool.openRead(id, caller)
  const chunks: Buffer[] = []
  for await (const chunk of opened.stream) chunks.push(Buffer.from(chunk))
  return Buffer.concat(chunks)
}

describe('CLI compute service', () => {
  it('returns an explicitly redacted provider and model view', () => {
    const { service } = createService([])

    const result = service.listPublicProviders()

    expect(result).toEqual([
      {
        id: 'provider-1',
        name: 'Provider One',
        apiType: 'openai-compatible',
        enabled: true,
        custom: true,
        storedCredentialConfigured: true,
        models: [
          {
            id: 'model-1',
            name: 'Model One',
            group: 'default',
            enabled: true,
            custom: false,
            vision: false,
            functionCall: false,
            reasoning: false,
            enableSearch: false,
            type: ModelType.Chat
          }
        ]
      }
    ])
    expect(JSON.stringify(result)).not.toContain('secret-key')
    expect(JSON.stringify(result)).not.toContain('private.example')
  })

  it('streams only typed raw-model events and never enables tools', async () => {
    const timestamps = [0, 5, 25, 40, 80]
    const { service, providerRuntime } = createService(
      [
        { type: 'text', content: 'Hel' },
        { type: 'text', content: '' },
        { type: 'reasoning', reasoning_content: 'Think' },
        { type: 'text', content: 'lo' },
        {
          type: 'usage',
          usage: { prompt_tokens: 2, completion_tokens: 3, total_tokens: 5 }
        },
        { type: 'stop', stop_reason: 'complete' }
      ],
      { now: () => timestamps.shift() ?? 80 }
    )
    const emitted: ModelInvokeEvent[] = []
    const signal = new AbortController().signal

    const result = await service.dispatchStream(
      modelsInvokeRoute.name,
      {
        providerId: provider.id,
        modelId: model.id,
        messages: [{ role: 'user', content: 'hello' }]
      },
      caller,
      'request-1',
      signal,
      async (event, data) => {
        expect(event).toBe(modelsInvokeRoute.name)
        emitted.push(data as ModelInvokeEvent)
      }
    )

    expect(result).toMatchObject({
      providerId: provider.id,
      modelId: model.id,
      text: 'Hello',
      reasoning: 'Think',
      usage: { totalTokens: 5 },
      finishReason: 'complete',
      latency: { queueMs: 20, firstEventMs: 40, firstTextMs: 40, totalMs: 80 }
    })
    expect(emitted.map((event) => event.type)).toEqual([
      'text_delta',
      'reasoning_delta',
      'text_delta',
      'usage',
      'stop'
    ])
    const streamCall = vi.mocked(providerRuntime.streamChat).mock.calls[0]
    expect(streamCall?.[6]).toEqual([])
    expect(streamCall?.[7]).toEqual({ signal })
  })

  it('persists video and speech results with typed media artifacts', async () => {
    const video = await createMediaService(ModelType.VideoGeneration)
    const videoResult = await video.service.dispatchStream(
      videosGenerateRoute.name,
      {
        providerId: provider.id,
        modelId: video.mediaModel.id,
        prompt: 'ocean waves',
        options: { duration: 8, generateAudio: true }
      },
      caller,
      'request-video',
      new AbortController().signal,
      async () => undefined
    )
    const videoArtifact = videosGenerateRoute.output.parse(videoResult).artifacts[0]
    expect(videoArtifact).toMatchObject({
      mimeType: 'video/mp4',
      filename: 'generated-video-1.mp4'
    })
    expect(await collectArtifact(video.artifactSpool, videoArtifact.id)).toEqual(
      Buffer.from('video')
    )

    const speech = await createMediaService(ModelType.TTS)
    const speechResult = await speech.service.dispatchStream(
      speechGenerateRoute.name,
      {
        providerId: provider.id,
        modelId: speech.mediaModel.id,
        text: 'hello',
        options: { voice: 'alloy', responseFormat: 'mp3' }
      },
      caller,
      'request-speech',
      new AbortController().signal,
      async () => undefined
    )
    const speechArtifact = speechGenerateRoute.output.parse(speechResult).artifacts[0]
    expect(speechArtifact).toMatchObject({
      mimeType: 'audio/mpeg',
      filename: 'generated-audio-1.mp3'
    })
    expect(await collectArtifact(speech.artifactSpool, speechArtifact.id)).toEqual(
      Buffer.from('audio')
    )
  })

  it('removes earlier artifacts when a later provider output is invalid', async () => {
    const media = await createMediaService(ModelType.ImageGeneration, {
      generateImageStandalone: vi.fn(async (providerId, _prompt, modelId) => ({
        providerId,
        modelId,
        images: [
          { data: 'Zmlyc3Q=', mimeType: 'image/png' },
          { data: 'invalid base64', mimeType: 'image/png' }
        ]
      }))
    })

    await expect(
      media.service.dispatchStream(
        imagesGenerateRoute.name,
        {
          providerId: provider.id,
          modelId: media.mediaModel.id,
          prompt: 'hello'
        },
        caller,
        'request-partial',
        new AbortController().signal,
        async () => undefined
      )
    ).rejects.toMatchObject({ code: 'unavailable' })
    expect(await readdir(media.artifactDirectory)).toEqual([])
  })

  it.each([
    [400, false],
    [401, false],
    [403, false],
    [429, true],
    [500, true],
    [200, false]
  ] as const)(
    'preserves media provider status %i and retryability %s without private data',
    async (statusCode, retryable) => {
      const error = Object.assign(new Error('private upstream response'), {
        statusCode,
        ...(statusCode === 200 ? { isRetryable: false } : {}),
        code: 'SECRET_PROVIDER_CODE',
        responseHeaders: { 'retry-after': 'secret-header-value' }
      })
      const media = await createMediaService(ModelType.ImageGeneration, {
        generateImageStandalone: vi.fn(async () => {
          throw error
        })
      })
      await expect(
        media.service.dispatchStream(
          imagesGenerateRoute.name,
          { providerId: provider.id, modelId: media.mediaModel.id, prompt: 'hello' },
          caller,
          'request-error',
          new AbortController().signal,
          async () => undefined
        )
      ).rejects.toMatchObject({
        code: 'unavailable',
        retriable: retryable,
        options: { details: { providerFailure: { statusCode, retryable } } }
      })
      expect(JSON.stringify(media.log.warn.mock.calls)).not.toMatch(
        /private upstream response|SECRET_PROVIDER_CODE|secret-header-value/
      )
    }
  )

  it.each([
    [ModelType.ImageGeneration, imagesGenerateRoute.name, 'generateImageStandalone'],
    [ModelType.VideoGeneration, videosGenerateRoute.name, 'generateVideoStandalone'],
    [ModelType.TTS, speechGenerateRoute.name, 'generateSpeechStandalone']
  ] as const)(
    'reports expired ChatGPT sign-in for %s without requesting retries',
    async (type, route, method) => {
      const media = await createMediaService(type, {
        [method]: vi.fn(async () => {
          throw new ProviderHttpError('private OAuth response', {
            statusCode: 400,
            code: 'chatgpt_sign_in_required',
            retryable: false
          })
        })
      })
      await expect(
        media.service.dispatchStream(
          route,
          {
            providerId: provider.id,
            modelId: media.mediaModel.id,
            ...(type === ModelType.TTS ? { text: 'hello' } : { prompt: 'hello' })
          },
          caller,
          'request-auth-error',
          new AbortController().signal,
          async () => undefined
        )
      ).rejects.toMatchObject({
        code: 'authentication_failed',
        message: 'ChatGPT sign-in is required. Reconnect ChatGPT in DeepChat.',
        retriable: false,
        options: { details: { providerFailure: { statusCode: 400, retryable: false } } }
      })
      expect(media.log.warn).not.toHaveBeenCalled()
    }
  )
})

import {
  IMAGE_GENERATION_MODERATION_VALUES,
  IMAGE_GENERATION_OUTPUT_FORMAT_VALUES,
  IMAGE_GENERATION_QUALITY_VALUES,
  OPENAI_IMAGE_GENERATION_BACKGROUND_VALUES
} from '../../imageGenerationSettings'
import { TTS_RESPONSE_FORMAT_VALUES } from '../../ttsSettings'
import type { ArtifactMetadata } from './artifacts.routes'
import {
  type EntityId,
  defineRouteContract,
  type,
  type RouteContractInput,
  type RouteContractOutput
} from '../common'

export type PublicImageGenerationOptions = {
  size?: string
  quality?: (typeof IMAGE_GENERATION_QUALITY_VALUES)[number]
  outputFormat?: (typeof IMAGE_GENERATION_OUTPUT_FORMAT_VALUES)[number]
  outputCompression?: number
  background?: (typeof OPENAI_IMAGE_GENERATION_BACKGROUND_VALUES)[number]
  moderation?: (typeof IMAGE_GENERATION_MODERATION_VALUES)[number]
}

export type PublicVideoGenerationOptions = {
  seconds?: string
  size?: string
  ratio?: string
  duration?: number
  resolution?: string
  watermark?: boolean
  generateAudio?: boolean
}

export type PublicSpeechGenerationOptions = {
  voice?: string
  responseFormat?: (typeof TTS_RESPONSE_FORMAT_VALUES)[number]
  speed?: number
  instructions?: string
}

export type MediaGenerationEvent =
  | {
      type: 'started'
      providerId: EntityId
      modelId: string
    }
  | {
      type: 'artifact'
      index: number
      artifact: ArtifactMetadata
    }

export const imagesGenerateRoute = defineRouteContract({
  name: 'images.generate',
  input: type<{
    providerId: EntityId
    modelId: string
    prompt: string
    options?: PublicImageGenerationOptions
  }>(),
  output: type<{
    providerId: EntityId
    modelId: string
    artifacts: ArtifactMetadata[]
    requestedOptions?: PublicImageGenerationOptions
    durationMs: number
  }>()
})

export const videosGenerateRoute = defineRouteContract({
  name: 'videos.generate',
  input: type<{
    providerId: EntityId
    modelId: string
    prompt: string
    options?: PublicVideoGenerationOptions
  }>(),
  output: type<{
    providerId: EntityId
    modelId: string
    artifacts: ArtifactMetadata[]
    requestedOptions?: PublicVideoGenerationOptions
    durationMs: number
  }>()
})

export const speechGenerateRoute = defineRouteContract({
  name: 'speech.generate',
  input: type<{
    providerId: EntityId
    modelId: string
    text: string
    options?: PublicSpeechGenerationOptions
  }>(),
  output: type<{
    providerId: EntityId
    modelId: string
    artifacts: ArtifactMetadata[]
    requestedOptions?: PublicSpeechGenerationOptions
    durationMs: number
  }>()
})

export type ImageGenerationInput = RouteContractInput<typeof imagesGenerateRoute>

export type ImageGenerationOutput = RouteContractOutput<typeof imagesGenerateRoute>

export type VideoGenerationInput = RouteContractInput<typeof videosGenerateRoute>

export type VideoGenerationOutput = RouteContractOutput<typeof videosGenerateRoute>

export type SpeechGenerationInput = RouteContractInput<typeof speechGenerateRoute>

export type SpeechGenerationOutput = RouteContractOutput<typeof speechGenerateRoute>

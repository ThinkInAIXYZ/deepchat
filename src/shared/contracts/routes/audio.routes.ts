import { type EntityId, defineRouteContract, type } from '../common'
import type { ArtifactId } from './artifacts.routes'

export const AUDIO_TRANSCRIPTION_MAX_INPUT_BYTES = 25 * 1024 * 1024

export const AUDIO_TRANSCRIPTION_MAX_TEXT_CHARACTERS = 1_000_000

export type AudioInputMimeType = string

export type AudioInputFilename = string

export type AudioTranscriptionUploadInput = {
  providerId: EntityId
  modelId: string
  mimeType: AudioInputMimeType
  filename?: AudioInputFilename
}

export type AudioTranscriptionArtifactInput = {
  providerId: EntityId
  modelId: string
  artifactId: ArtifactId
}

export type AudioTranscriptionOutput = {
  providerId: EntityId
  modelId: string
  text: string
  truncated: boolean
  inputBytes: number
  mimeType: AudioInputMimeType
  durationMs: number
}

export const audioTranscribeUploadRoute = defineRouteContract({
  name: 'audio.transcribeUpload',
  input: type<AudioTranscriptionUploadInput>(),
  output: type<AudioTranscriptionOutput>()
})

export const audioTranscribeArtifactRoute = defineRouteContract({
  name: 'audio.transcribeArtifact',
  input: type<AudioTranscriptionArtifactInput>(),
  output: type<AudioTranscriptionOutput>()
})

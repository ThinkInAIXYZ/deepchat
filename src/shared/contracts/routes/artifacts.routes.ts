import { type } from '../common'
import { defineRouteContract } from '../contract'
import type { TimestampMs } from '../json'

const MAX_DATE_TIMESTAMP_MS = 8_640_000_000_000_000

export type ArtifactId = string

export type ArtifactMetadata = {
  id: ArtifactId
  requestId: string
  owner: 'human' | 'agent'
  mimeType: string
  size: number
  sha256: string
  filename: string
  createdAt: TimestampMs
  expiresAt: TimestampMs
}

export const artifactsDescribeRoute = defineRouteContract({
  name: 'artifacts.describe',
  input: type<{ id: ArtifactId }>(),
  output: type<{ artifact: ArtifactMetadata }>()
})

export const artifactsReadRoute = defineRouteContract({
  name: 'artifacts.read',
  input: type<{ id: ArtifactId }>(),
  output: type<{ artifact: ArtifactMetadata }>()
})

export const artifactsDeleteRoute = defineRouteContract({
  name: 'artifacts.delete',
  input: type<{ id: ArtifactId }>(),
  output: type<{ deleted: true }>()
})

import type { MetricType } from '@shared/types/knowledge'

export const EMBEDDING_TEST_KEY = 'sample'

function calcNorm(vector: number[]): number {
  return Math.sqrt(vector.reduce((sum, v) => sum + v * v, 0))
}

export function isNormalized(vector: number[], tolerance = 1e-3): boolean {
  if (!vector || !Array.isArray(vector) || vector.length === 0) return false
  if (tolerance < 0) throw new Error('Tolerance must be non-negative')
  if (vector.some((v) => typeof v !== 'number' || !isFinite(v))) return false

  const norm = calcNorm(vector)
  return Math.abs(norm - 1) <= tolerance
}
export function normalized(vector: number[]): number[] {
  if (!vector || !Array.isArray(vector) || vector.length === 0) {
    throw new Error('Vector cannot be empty')
  }
  const norm = calcNorm(vector)
  if (norm === 0) {
    throw new Error('Cannot normalize zero vector')
  }
  return vector.map((v) => v / norm)
}
export function ensureNormalized(vector: number[], tolerance = 1e-3): number[] {
  if (!vector || !Array.isArray(vector) || vector.length === 0) {
    throw new Error('Vector cannot be empty')
  }
  if (tolerance < 0) throw new Error('Tolerance must be non-negative')
  const norm = calcNorm(vector)
  if (norm === 0) {
    throw new Error('Cannot normalize zero vector')
  }
  if (Math.abs(norm - 1) <= tolerance) {
    return vector
  }
  return vector.map((v) => v / norm)
}

export function normalizeDistance(distance: number, metric: MetricType): number {
  if (metric === 'cosine') {
    const clipped = Math.min(Math.max(distance, 0), 1)
    return 1 - clipped
  } else if (metric === 'ip') {
    const k = 0.04
    const sigmoid = 1 / (1 + Math.exp(Math.sign(distance) * Math.pow(distance, 2) * k))
    return sigmoid
  } else {
    throw new Error(`Unsupported metric: ${metric}`)
  }
}

export function getMetric(normalized: boolean): MetricType {
  return normalized ? 'cosine' : 'ip'
}

import { describe, expect, it, vi } from 'vitest'
import { RendererPerformanceLogService } from '@/app/rendererPerformanceLogService'

const createFs = (overrides: Record<string, unknown> = {}) => ({
  appendFile: vi.fn().mockResolvedValue(undefined),
  mkdir: vi.fn().mockResolvedValue(undefined),
  rename: vi.fn().mockResolvedValue(undefined),
  stat: vi.fn().mockRejectedValue(Object.assign(new Error('missing'), { code: 'ENOENT' })),
  unlink: vi.fn().mockRejectedValue(Object.assign(new Error('missing'), { code: 'ENOENT' })),
  ...overrides
})

const validRecord = {
  schemaVersion: 1 as const,
  source: 'chat-main' as const,
  scope: 'startup' as const,
  phase: 'interactive' as const,
  outcome: 'completed' as const,
  elapsedMs: 42,
  startupRunId: 'main:run-1'
}

describe('RendererPerformanceLogService', () => {
  it('persists a sanitized, timestamped NDJSON record', async () => {
    const fs = createFs()
    const service = new RendererPerformanceLogService(
      { get: vi.fn(() => true) } as never,
      () => '/user-data',
      fs,
      () => 1234
    )

    await expect(service.record(validRecord)).resolves.toBe(true)

    expect(fs.mkdir).toHaveBeenCalledWith('/user-data/logs', { recursive: true })
    expect(fs.appendFile).toHaveBeenCalledWith(
      '/user-data/logs/renderer-performance.ndjson',
      `${JSON.stringify({ ...validRecord, recordedAt: 1234 })}\n`,
      'utf-8'
    )
  })
})

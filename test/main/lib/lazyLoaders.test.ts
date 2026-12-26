import { beforeEach, describe, expect, it, vi } from 'vitest'

const loadMocks = vi.hoisted(() => ({
  duckDb: vi.fn(),
  sharp: vi.fn()
}))

vi.mock('@duckdb/node-api', async () => loadMocks.duckDb())
vi.mock('sharp', async () => loadMocks.sharp())

describe('lazy native module loaders', () => {
  beforeEach(() => {
    vi.resetModules()
    loadMocks.duckDb.mockReset()
    loadMocks.sharp.mockReset()
  })

  it('clears a rejected DuckDB load so a later call retries and caches the retry result', async () => {
    loadMocks.duckDb
      .mockRejectedValueOnce(new Error('Cannot find module @duckdb/node-api'))
      .mockResolvedValue({ DuckDBInstance: class DuckDBInstance {} })
    const { loadDuckDb } = await import('@/lib/loadDuckDb')

    await expect(loadDuckDb()).rejects.toThrow()
    const retried = await loadDuckDb()
    expect(retried.DuckDBInstance).toBeDefined()
    await expect(loadDuckDb()).resolves.toBe(retried)
    expect(loadMocks.duckDb).toHaveBeenCalledTimes(2)
  })

  it('clears a rejected sharp load so a later call retries and unwraps default', async () => {
    const sharp = vi.fn()
    loadMocks.sharp.mockRejectedValueOnce(new Error('sharp native binding unavailable'))
    loadMocks.sharp.mockResolvedValue({ default: sharp })
    const { loadSharp } = await import('@/lib/loadSharp')

    await expect(loadSharp()).rejects.toThrow()
    await expect(loadSharp()).resolves.toBe(sharp)
    await expect(loadSharp()).resolves.toBe(sharp)
    expect(loadMocks.sharp).toHaveBeenCalledTimes(2)
  })
})

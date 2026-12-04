import { describe, expect, it, vi } from 'vitest'
import { MainLogger, type MainLogPersistence } from '@/logging/mainLogger'

function createPersistence(overrides: Partial<MainLogPersistence> = {}) {
  return {
    enable: vi.fn(() => true),
    disable: vi.fn(),
    write: vi.fn(() => 'written' as const),
    ...overrides
  }
}

function createLogger(
  overrides: {
    persistence?: ReturnType<typeof createPersistence>
    appVersion?: string
    writeConsole?: ReturnType<typeof vi.fn> | false
    warn?: ReturnType<typeof vi.fn>
    now?: ReturnType<typeof vi.fn>
  } = {}
) {
  const persistence = overrides.persistence ?? createPersistence()
  const writeConsole =
    overrides.writeConsole === false ? undefined : (overrides.writeConsole ?? vi.fn())
  const warn = overrides.warn ?? vi.fn()
  const logger = new MainLogger({
    persistence,
    appVersion: overrides.appVersion ?? '1.2.3',
    processInstanceId: '3f70b2a5-b28b-4786-8e45-e50ec018a02f',
    now: overrides.now ?? (() => new Date('2026-08-10T12:34:56.789Z')),
    writeConsole,
    warn
  })
  return { logger, persistence, writeConsole, warn }
}

function emitShutdown(logger: MainLogger, durationMs: number): void {
  logger.emit('app.shutdown.terminal', { outcome: 'completed', durationMs })
}

function parseWrittenLines(persistence: ReturnType<typeof createPersistence>) {
  return persistence.write.mock.calls.flatMap(([, line], index) =>
    persistence.write.mock.results[index]?.value === 'written' ? [JSON.parse(line)] : []
  )
}

describe('MainLogger', () => {
  it('does no projection or record allocation while all output is disabled', () => {
    const now = vi.fn(() => new Date('2026-08-10T12:34:56.789Z'))
    const { logger, persistence, warn } = createLogger({ writeConsole: false, now })
    logger.setPersistenceEnabled(false)
    expect(logger.isOutputEnabled()).toBe(false)

    emitShutdown(logger, Number.NaN)
    emitShutdown(logger, 1)
    expect(now).not.toHaveBeenCalled()
    expect(warn).not.toHaveBeenCalled()

    logger.setPersistenceEnabled(true)
    expect(logger.isOutputEnabled()).toBe(true)
    emitShutdown(logger, 2)

    expect(parseWrittenLines(persistence)).toEqual([
      expect.objectContaining({ seq: 1, context: { outcome: 'completed', durationMs: 2 } })
    ])
    expect(now).toHaveBeenCalledOnce()
  })

  it('enforces the startup buffer byte limit independently of its record limit', () => {
    const { logger, persistence } = createLogger({ appVersion: `1.${'v'.repeat(3000)}` })
    for (let durationMs = 1; durationMs <= 30; durationMs += 1) {
      emitShutdown(logger, durationMs)
    }

    logger.setPersistenceEnabled(true)

    const records = parseWrittenLines(persistence)
    const lifecycleRecords = records.filter(({ event }) => event === 'app.shutdown.terminal')
    const lifecycleBytes = persistence.write.mock.calls
      .filter(([, line]) => JSON.parse(line).event === 'app.shutdown.terminal')
      .reduce((total, [, line]) => total + Buffer.byteLength(line, 'utf8') + 1, 0)
    expect(lifecycleRecords.length).toBeLessThan(30)
    expect(lifecycleBytes).toBeLessThanOrEqual(64 * 1024)
    expect(records.at(-1)).toMatchObject({
      event: 'logging.startup_buffer.dropped',
      context: { droppedCount: 30 - lifecycleRecords.length }
    })
  })

  it('contains projection and persistence failures', () => {
    const persistence = createPersistence({ write: vi.fn(() => 'failed' as const) })
    const { logger, warn } = createLogger({ persistence })
    logger.setPersistenceEnabled(true)

    expect(() =>
      logger.emit('app.shutdown.terminal', {
        outcome: 'completed',
        durationMs: Number.NaN
      })
    ).not.toThrow()
    emitShutdown(logger, 1)
    emitShutdown(logger, 2)

    expect(persistence.write).toHaveBeenCalledTimes(1)
    expect(persistence.disable).toHaveBeenCalledTimes(1)
    expect(warn.mock.calls.map(([warning]) => warning)).toEqual([
      'event_rejected',
      'persistence_failed'
    ])
  })

  it('drops one rejected record, explains its sequence gap, and keeps persistence enabled', () => {
    const write = vi
      .fn<MainLogPersistence['write']>()
      .mockReturnValueOnce('rejected')
      .mockReturnValue('written')
    const persistence = createPersistence({ write })
    const { logger, warn } = createLogger({ persistence })
    logger.setPersistenceEnabled(true)

    emitShutdown(logger, 1)
    emitShutdown(logger, 2)

    expect(parseWrittenLines(persistence)).toEqual([
      expect.objectContaining({
        seq: 2,
        event: 'logging.record.dropped',
        context: { recordSeq: 1, reason: 'record_rejected' }
      }),
      expect.objectContaining({ seq: 3, event: 'app.shutdown.terminal' })
    ])
    expect(persistence.disable).not.toHaveBeenCalled()
    expect(warn).toHaveBeenCalledOnce()
    expect(warn).toHaveBeenCalledWith('record_rejected')
  })

  it('fails closed when persistence cannot be enabled', () => {
    const persistence = createPersistence({ enable: vi.fn(() => false) })
    const { logger, warn } = createLogger({ persistence })
    emitShutdown(logger, 1)

    expect(() => logger.setPersistenceEnabled(true)).not.toThrow()
    emitShutdown(logger, 2)

    expect(persistence.write).not.toHaveBeenCalled()
    expect(persistence.disable).toHaveBeenCalledTimes(1)
    expect(warn).toHaveBeenCalledWith('persistence_failed')
  })
})

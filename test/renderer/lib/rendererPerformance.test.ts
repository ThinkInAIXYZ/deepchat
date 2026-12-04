import { describe, expect, it, vi } from 'vitest'
import { RendererPerformanceReporter } from '@/platform/performance/rendererPerformance'

describe('RendererPerformanceReporter', () => {
  it('correlates buffered startup phases with the bootstrap run without exposing session state', async () => {
    const submit = vi.fn().mockResolvedValue(true)
    const reporter = new RendererPerformanceReporter(submit, () => 150)
    reporter.recordStartup('shell-mounted')
    reporter.setEnabled(true)
    expect(submit).not.toHaveBeenCalled()

    reporter.recordStartup('bootstrap-ready', { startupRunId: 'main:run-1' })
    reporter.recordStartup('interactive')

    await vi.waitFor(() => expect(submit).toHaveBeenCalledTimes(3))
    expect(submit.mock.calls.map(([record]) => record)).toEqual([
      expect.objectContaining({ phase: 'shell-mounted', startupRunId: 'main:run-1' }),
      expect.objectContaining({ phase: 'bootstrap-ready', startupRunId: 'main:run-1' }),
      expect.objectContaining({ phase: 'interactive', startupRunId: 'main:run-1' })
    ])
    expect(JSON.stringify(submit.mock.calls)).not.toContain('sessionId')
  })

  it('drops records while disabled and stops accepting records after disposal', async () => {
    const submit = vi.fn().mockResolvedValue(true)
    const reporter = new RendererPerformanceReporter(submit)

    reporter.recordChatSession('selected', 2)
    reporter.setEnabled(false)
    reporter.setEnabled(true)
    reporter.dispose()
    reporter.recordChatSession('messages-committed', 2)

    await Promise.resolve()
    expect(submit).not.toHaveBeenCalled()
  })
})

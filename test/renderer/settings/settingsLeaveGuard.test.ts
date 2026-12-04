import { describe, expect, it, vi } from 'vitest'
import { SettingsLeaveGuard } from '../../../src/renderer/settings/services/settingsLeaveGuard'

describe('SettingsLeaveGuard', () => {
  it('does not offer discard while work is in flight and resumes when it becomes clean', async () => {
    const guard = new SettingsLeaveGuard()
    const lease = guard.register({ id: 'agent-editor', onDiscard: vi.fn() })
    lease.setRisk('busy')

    const leave = guard.requestLeave()
    expect(guard.getSnapshot()).toMatchObject({ risk: 'busy', promptOpen: true })
    expect(guard.discardAndLeave()).toBe(false)

    lease.setRisk('dirty')
    expect(guard.getSnapshot()).toMatchObject({ risk: 'dirty', promptOpen: true })
    lease.setRisk('clean')

    await expect(leave).resolves.toBe(true)
  })
})

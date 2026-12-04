import { afterEach, describe, expect, it, vi } from 'vitest'
import type { DetectedApp } from '@/workspace/openInApp/detectors'

const { spawnMock, execFileMock } = vi.hoisted(() => ({
  spawnMock: vi.fn(),
  execFileMock: vi.fn()
}))

vi.mock('child_process', () => ({
  spawn: spawnMock,
  execFile: (...args: unknown[]) => execFileMock(...args)
}))

import { launchApp } from '@/workspace/openInApp/launchers'

const fleetDesktop: DetectedApp = {
  definition: {
    id: 'fleet',
    name: 'Fleet',
    kind: 'editor',
    detect: { linux: { type: 'linuxApp', desktopIds: ['fleet.desktop'] } },
    launch: { linux: { type: 'exec' } }
  },
  launchTarget: '/usr/share/applications/fleet.desktop',
  launchOverride: { type: 'desktopEntry' }
}

describe('launchApp', () => {
  afterEach(() => {
    spawnMock.mockReset()
    execFileMock.mockReset()
  })

  it('rejects when gio launch fails after spawn', async () => {
    execFileMock.mockImplementation((...args: unknown[]) => {
      const callback = args.at(-1) as (error: Error | null, result?: unknown) => void
      callback(new Error('gio: unable to find desktop file'))
    })

    await expect(launchApp(fleetDesktop, '/tmp/file.ts', 'linux')).rejects.toThrow(
      'gio: unable to find desktop file'
    )
    expect(spawnMock).not.toHaveBeenCalled()
  })
})

import { describe, expect, it, vi } from 'vitest'
import { MainShutdownCoordinator } from '@/app/mainShutdownCoordinator'
import {
  coordinateApplicationDataReset,
  type ApplicationDataResetDependencies
} from '@/app/applicationDataReset'
import type { CliLauncherStatus } from '@/cli/launcherService'

const INSTALLED_STATUS: CliLauncherStatus = {
  state: 'installed',
  reason: null,
  commandPath: '/home/user/.local/bin/deepchat',
  shellConfigPath: '/home/user/.profile'
}

function createDependencies(
  status: CliLauncherStatus = INSTALLED_STATUS
): ApplicationDataResetDependencies & {
  cliLauncher: {
    getStatus: ReturnType<typeof vi.fn>
    removeOwnedLauncher: ReturnType<typeof vi.fn>
  }
  logger: { warn: ReturnType<typeof vi.fn> }
  resetDataByType: ReturnType<typeof vi.fn>
} {
  const shutdown = new MainShutdownCoordinator(async () => {}, {
    started: vi.fn(),
    terminal: vi.fn()
  })
  return {
    cliLauncher: {
      getStatus: vi.fn().mockResolvedValue(status),
      removeOwnedLauncher: vi.fn().mockResolvedValue({
        ...status,
        state: 'not-installed',
        reason: null
      })
    },
    logger: { warn: vi.fn() },
    stop: () => shutdown.request('data_reset'),
    resetDataByType: vi.fn().mockResolvedValue(undefined)
  }
}

describe('coordinateApplicationDataReset', () => {
  it('continues resetting when launcher inspection or removal fails', async () => {
    const inspectionFailure = createDependencies()
    inspectionFailure.cliLauncher.getStatus.mockRejectedValueOnce(
      Object.assign(new Error('sensitive path'), { code: 'EACCES' })
    )

    await coordinateApplicationDataReset('all', inspectionFailure)

    expect(inspectionFailure.cliLauncher.removeOwnedLauncher).not.toHaveBeenCalled()
    expect(inspectionFailure.logger.warn).toHaveBeenCalledWith(
      '[CLI] Launcher cleanup did not complete during full data reset',
      { reason: 'status-inspection-failed', errorCode: 'EACCES' }
    )
    expect(JSON.stringify(inspectionFailure.logger.warn.mock.calls[0])).not.toContain(
      'sensitive path'
    )
    expect(inspectionFailure.resetDataByType).toHaveBeenCalledWith('all')

    const removalFailure = createDependencies()
    removalFailure.cliLauncher.removeOwnedLauncher.mockRejectedValueOnce(
      Object.assign(new Error('sensitive path'), { code: 'EPERM' })
    )

    await coordinateApplicationDataReset('all', removalFailure)

    expect(removalFailure.logger.warn).toHaveBeenCalledWith(
      '[CLI] Launcher cleanup did not complete during full data reset',
      { reason: 'launcher-removal-failed', errorCode: 'EPERM' }
    )
    expect(removalFailure.resetDataByType).toHaveBeenCalledWith('all')
  })
})

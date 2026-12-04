import {
  chatStreamCompletedEvent,
  settingsChangedEvent,
  sessionsUpdatedEvent
} from '@shared/contracts/events'
import {
  DEEPCHAT_ROUTE_CATALOG,
  chatStopStreamRoute,
  sessionsActivateRoute,
  sessionsGetPermissionModeRoute,
  settingsGetSnapshotRoute,
  sessionsDeactivateRoute,
  sessionsGetActiveRoute,
  sessionsListRoute,
  sessionsRestoreRoute,
  sessionsSetPermissionModeRoute
} from '@shared/contracts/routes'

describe('main kernel contracts', () => {
  it('validates database repair and browser sandbox utility route payloads', () => {
    expect(DEEPCHAT_ROUTE_CATALOG['browser.clearSandboxData'].input.parse({})).toEqual({})

    expect(
      DEEPCHAT_ROUTE_CATALOG['databaseSecurity.repairSchema'].output.parse({
        report: {
          startedAt: 1,
          finishedAt: 2,
          status: 'healthy',
          backupPath: null,
          diagnosisBeforeRepair: {
            checkedAt: 1,
            isHealthy: true,
            issues: [],
            repairableIssues: [],
            manualIssues: []
          },
          diagnosisAfterRepair: {
            checkedAt: 2,
            isHealthy: true,
            issues: [],
            repairableIssues: [],
            manualIssues: []
          },
          repairedIssues: [],
          remainingIssues: []
        }
      })
    ).toEqual({
      report: expect.objectContaining({
        status: 'healthy',
        repairedIssues: [],
        remainingIssues: []
      })
    })

    expect(() =>
      DEEPCHAT_ROUTE_CATALOG['databaseSecurity.repairSchema'].output.parse({
        report: {
          status: 'unknown'
        }
      })
    ).toThrow()
  })

  it('accepts auto approve in session permission mode contracts', () => {
    expect(
      sessionsSetPermissionModeRoute.input.parse({
        sessionId: 'session-1',
        mode: 'auto_approve'
      })
    ).toEqual({
      sessionId: 'session-1',
      mode: 'auto_approve'
    })

    expect(
      sessionsGetPermissionModeRoute.output.parse({
        mode: 'auto_approve'
      })
    ).toEqual({
      mode: 'auto_approve'
    })
  })
})

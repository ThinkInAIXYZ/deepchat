import { describe, expect, it, vi } from 'vitest'
import { approvalsResolveRoute } from '@shared/contracts/routes'
import { createApprovalRoutes } from '@/approval'

describe('approval routes', () => {
  it('rejects CLI callers before resolution', async () => {
    const resolve = vi.fn(() => true)
    const routes = createApprovalRoutes({ resolve })
    const handler = routes.get(approvalsResolveRoute.name)!

    await expect(
      handler(
        { requestId: 'approval-request-1234', decision: 'denied' },
        {
          caller: {
            kind: 'cli',
            principal: 'human',
            connectionId: 'connection-1',
            scopes: []
          }
        }
      )
    ).rejects.toThrow('Route requires a renderer caller')
    expect(resolve).not.toHaveBeenCalled()
  })
})

import { describe, expect, it, vi } from 'vitest'
import { createRendererRouteContext } from '@/routes/routeRegistry'
import { notificationAcknowledgePresentationRoute } from '@shared/contracts/routes'
import { createNotificationRoutes } from '@/notifications/routes'

describe('notification routes', () => {
  it('rejects malformed acknowledgement identities at the route boundary', async () => {
    const acknowledgePresentation = vi.fn()
    const routes = createNotificationRoutes({
      rendererReady: vi.fn(),
      acknowledgePresentation
    })

    await expect(
      routes.get(notificationAcknowledgePresentationRoute.name)?.(
        { episodeId: '' },
        createRendererRouteContext(42, 7)
      )
    ).rejects.toThrow()
    expect(acknowledgePresentation).not.toHaveBeenCalled()
  })
})

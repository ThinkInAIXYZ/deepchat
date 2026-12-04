import { describe, expect, it } from 'vitest'
import { requireRendererCaller, type RouteContext } from '@/routes/routeRegistry'

describe('route caller context', () => {
  it.each<RouteContext>([
    {
      caller: {
        kind: 'cli',
        principal: 'human',
        connectionId: 'connection-1',
        scopes: ['system:read']
      }
    },
    {
      caller: {
        kind: 'cli',
        principal: 'agent',
        connectionId: 'connection-2',
        tokenId: 'token-id-session-1',
        scopes: ['models:invoke'],
        conversationId: 'session-1',
        expiresAt: Date.now() + 60_000
      }
    },
    {
      caller: {
        kind: 'internal',
        component: 'scheduler'
      }
    }
  ])('rejects non-renderer identity %# at renderer boundaries', (context) => {
    expect(() => requireRendererCaller(context)).toThrow('Route requires a renderer caller')
  })
})

import { describe, expect, it, vi } from 'vitest'

describe('pageRouter.initialize', () => {
  it('falls back to new thread when active session lookup fails', async () => {
    vi.resetModules()

    const sessionClient = {
      getActive: vi.fn().mockRejectedValue(new Error('boom'))
    }

    vi.doMock('pinia', async () => {
      const actual = await vi.importActual<typeof import('pinia')>('pinia')
      return {
        ...actual,
        defineStore: (_id: string, setup: () => unknown) => setup
      }
    })

    vi.doMock('../../../src/renderer/api/SessionClient', () => ({
      createSessionClient: vi.fn(() => sessionClient)
    }))

    const { usePageRouterStore } = await import('@/stores/ui/pageRouter')
    const store = usePageRouterStore()

    await store.initialize()

    expect(store.route.value).toEqual({ name: 'newThread' })
    expect(store.error.value).toContain('boom')
  })
})

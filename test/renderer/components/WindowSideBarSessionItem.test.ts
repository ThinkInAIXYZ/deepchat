import { describe, expect, it, vi } from 'vitest'
import { mount } from '@vue/test-utils'

const createSession = (options?: {
  isPinned?: boolean
  status?: 'none' | 'working' | 'completed' | 'error'
}) => ({
  id: 'session-1',
  title: 'Session Title',
  agentId: 'deepchat',
  status: options?.status ?? ('none' as const),
  projectDir: '',
  providerId: 'provider-1',
  modelId: 'model-1',
  isPinned: options?.isPinned ?? false,
  isDraft: false,
  createdAt: 1,
  updatedAt: 1
})

const mountComponent = async (options?: {
  isPinned?: boolean
  status?: 'none' | 'working' | 'completed' | 'error'
  heroHidden?: boolean
  pinFeedbackMode?: 'pinning' | 'unpinning' | null
  shortcutBadgeLabel?: string | null
  shortcutBadgeVisible?: boolean
}) => {
  vi.resetModules()

  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string) => key
    })
  }))

  const WindowSideBarSessionItem = (await import('@/components/WindowSideBarSessionItem.vue'))
    .default

  const wrapper = mount(WindowSideBarSessionItem, {
    props: {
      session: createSession(options),
      active: false,
      region: options?.isPinned ? 'pinned' : 'grouped',
      heroHidden: options?.heroHidden ?? false,
      pinFeedbackMode: options?.pinFeedbackMode ?? null,
      shortcutBadgeLabel: options?.shortcutBadgeLabel ?? null,
      shortcutBadgeVisible: options?.shortcutBadgeVisible ?? false
    },
    global: {
      stubs: {
        Icon: true
      }
    }
  })

  return wrapper
}

describe('WindowSideBarSessionItem', () => {
  it('renders shortcut badges independently from the delete action', async () => {
    const badgeWrapper = await mountComponent({
      shortcutBadgeLabel: '⌘2',
      shortcutBadgeVisible: true
    })

    const badge = badgeWrapper.find('[data-testid="sidebar-session-shortcut-badge"]')

    expect(badge.exists()).toBe(true)
    expect(badge.text()).toBe('⌘2')
    expect(badge.attributes('aria-label')).toBe('thread.actions.switchWithShortcut')
    expect(badgeWrapper.find('[aria-label="thread.actions.delete"]').exists()).toBe(false)
    expect(badgeWrapper.find('.right-button').attributes('data-shortcut-badge-visible')).toBe(
      'true'
    )

    const normalWrapper = await mountComponent({
      shortcutBadgeLabel: '⌘2',
      shortcutBadgeVisible: false
    })

    expect(normalWrapper.find('[data-testid="sidebar-session-shortcut-badge"]').exists()).toBe(
      false
    )
    expect(normalWrapper.find('[aria-label="thread.actions.delete"]').exists()).toBe(true)
    expect(
      normalWrapper.find('.right-button').attributes('data-shortcut-badge-visible')
    ).toBeUndefined()
  }, 10000)
})

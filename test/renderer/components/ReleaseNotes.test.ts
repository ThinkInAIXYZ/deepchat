import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import ReleaseNotes from '../../../src/renderer/settings/components/ReleaseNotes.vue'

const { openExternal } = vi.hoisted(() => ({
  openExternal: vi.fn().mockResolvedValue(undefined)
}))

vi.mock('@api/BrowserClient', () => ({
  createBrowserClient: () => ({ openExternal })
}))

vi.mock('@/stores/theme', () => ({
  useThemeStore: () => ({ isDark: false })
}))

vi.mock('vue-i18n', () => ({
  useI18n: () => ({ t: () => 'Release Notes' })
}))

const releaseUrl = 'https://github.com/ThinkInAIXYZ/deepchat/releases/tag/v1.1.3'
const markdown = `## Changes

- **Fixed** update notes
- 修复日志中的 \`Markdown\` 排版

[Details](/ThinkInAIXYZ/deepchat/pull/123)
`
const atomHtml = `<h2>Changes</h2>
<ul>
<li><strong>Fixed</strong> update notes</li>
<li>修复日志中的 <code>Markdown</code> 排版</li>
</ul>
<p><a href="/ThinkInAIXYZ/deepchat/pull/123">Details</a></p>`

const renderNotes = async (content: string) => {
  const wrapper = mount(ReleaseNotes, { props: { content, releaseUrl } })
  await flushPromises()
  return wrapper
}

describe('ReleaseNotes with the real Markdown renderer', () => {
  beforeEach(() => {
    openExternal.mockClear()
  })

  it.each([markdown, atomHtml])(
    'renders structured notes and opens release-relative links',
    async (content) => {
      const wrapper = await renderNotes(content)

      expect(wrapper.get('h2').text()).toBe('Changes')
      expect(wrapper.findAll('li').map((item) => item.text())).toEqual([
        'Fixed update notes',
        '修复日志中的 Markdown 排版'
      ])
      expect(wrapper.get('strong').text()).toBe('Fixed')
      expect(wrapper.get('code').text()).toBe('Markdown')
      expect(wrapper.attributes('aria-label')).toBe('Release Notes')
      expect(wrapper.attributes('tabindex')).toBe('0')

      const preventDefault = vi.spyOn(Event.prototype, 'preventDefault')
      await wrapper.get('a').trigger('click')

      expect(preventDefault).toHaveBeenCalled()
      expect(openExternal).toHaveBeenCalledExactlyOnceWith(
        'https://github.com/ThinkInAIXYZ/deepchat/pull/123'
      )
    }
  )
})

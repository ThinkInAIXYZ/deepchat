import { describe, expect, it, vi } from 'vitest'

vi.mock('vue-i18n', async () => vi.importActual('vue-i18n'))

import { createRendererI18n } from '@/i18n/bootstrap'
import { loadLocaleMessages } from '@/i18n'

describe('renderer locale loading', () => {
  it('reuses the same locale import promise', async () => {
    const firstLoad = loadLocaleMessages('en-US')
    const secondLoad = loadLocaleMessages('en')

    expect(secondLoad).toBe(firstLoad)
    expect(await firstLoad).toHaveProperty('common')
  })

  it.each(['bo-CN', 'ug-CN', 'mn-Mong-CN'])(
    'loads %s and interpolates translated messages',
    async (locale) => {
      const messages = await loadLocaleMessages(locale)
      const { i18n } = await createRendererI18n({
        getLanguageState: async () => ({
          requestedLanguage: locale,
          locale,
          direction: 'auto'
        })
      })

      expect(i18n.global.locale.value).toBe(locale)
      expect(messages).toHaveProperty('common.cancel', i18n.global.t('common.cancel'))
      expect(i18n.global.t('common.cancel')).not.toBe('Cancel')
      expect(
        i18n.global.t('settings.provider.dialog.disableAllModels.content', { name: 'Example' })
      ).toContain('Example')
    }
  )
})

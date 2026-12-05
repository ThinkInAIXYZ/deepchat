import { describe, expect, it } from 'vitest'

import { contextMenuTranslations } from '@shared/i18n'
import { FALLBACK_LOCALE, resolveSupportedLocale } from '@shared/locales'

describe('shared locale manifest', () => {
  it('resolves exact locales before explicit language fallbacks', () => {
    expect(resolveSupportedLocale('zh-TW')).toBe('zh-TW')
    expect(resolveSupportedLocale('zh_HK')).toBe('zh-HK')
    expect(resolveSupportedLocale('zh-Hant')).toBe('zh-TW')
    expect(resolveSupportedLocale('zh-Hant-HK')).toBe('zh-HK')
    expect(resolveSupportedLocale('zh-Hans-HK')).toBe('zh-CN')
    expect(resolveSupportedLocale('fr-CA')).toBe('fr-FR')
    expect(resolveSupportedLocale('de-AT')).toBe('de-DE')
    expect(resolveSupportedLocale('bo_CN')).toBe('bo-CN')
    expect(resolveSupportedLocale('bo-Tibt-CN')).toBe('bo-CN')
    expect(resolveSupportedLocale('ug_CN')).toBe('ug-CN')
    expect(resolveSupportedLocale('ug-Arab-CN')).toBe('ug-CN')
    expect(resolveSupportedLocale('mn_CN')).toBe('mn-Mong-CN')
    expect(resolveSupportedLocale('mn-Mong')).toBe('mn-Mong-CN')
    expect(resolveSupportedLocale('ar')).toBe('ar-SA')
    expect(resolveSupportedLocale('ar-EG')).toBe('ar-SA')
    expect(resolveSupportedLocale('unknown')).toBe(FALLBACK_LOCALE)
  })
})

describe('native menu translations', () => {
  it.each(['bo-CN', 'ug-CN', 'mn-Mong-CN', 'ar-SA'] as const)(
    'provides every native menu label for %s',
    (locale) => {
      expect(Object.keys(contextMenuTranslations[locale] ?? {}).sort()).toEqual(
        Object.keys(contextMenuTranslations['en-US']).sort()
      )
    }
  )
})

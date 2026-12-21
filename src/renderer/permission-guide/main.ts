import '../src/assets/main.css'
import { createApp } from 'vue'
import PermissionGuideApp from './PermissionGuideApp.vue'
import { createRendererI18n } from '../src/i18n/bootstrap'
import { loadLocaleMessages, resolveSupportedLocale } from '../src/i18n'
import { ensureIconsLoaded } from '../src/lib/iconLoader'
import {
  applyDocumentAppearance,
  resolveDocumentDirection
} from '../src/foundation/appearance/documentAppearance'

const applyTheme = (theme: 'dark' | 'light') => {
  applyDocumentAppearance({ theme, themeDataset: true, disableThemeTransition: true })
}

async function bootstrap() {
  const [{ i18n, languageState }, initialTheme] = await Promise.all([
    createRendererI18n({
      getLanguageState: async () => {
        const locale = resolveSupportedLocale(await window.freefallPermissionGuide.getLanguage())
        return {
          requestedLanguage: locale,
          locale,
          direction: resolveDocumentDirection(locale)
        }
      },
      onError: (message, error) => {
        console.warn(message, error)
      }
    }),
    window.freefallPermissionGuide.getTheme().catch((): 'light' => 'light'),
    ensureIconsLoaded()
  ])

  const initialLocale = resolveSupportedLocale(languageState.locale)
  applyDocumentAppearance({
    theme: initialTheme,
    themeDataset: true,
    disableThemeTransition: true,
    language: initialLocale,
    direction: resolveDocumentDirection(initialLocale)
  })

  const app = createApp(PermissionGuideApp)
  app.use(i18n)
  app.mount('#app')

  let languageRevision = 0
  const unsubscribeLanguage = window.freefallPermissionGuide.onLanguageChanged(async (language) => {
    const revision = ++languageRevision
    const locale = resolveSupportedLocale(language)
    try {
      const messages = await loadLocaleMessages(locale)
      if (revision !== languageRevision) return
      i18n.global.setLocaleMessage(locale, messages)
      i18n.global.locale.value = locale
      applyDocumentAppearance({
        language: locale,
        direction: resolveDocumentDirection(locale)
      })
    } catch (error) {
      if (revision === languageRevision) {
        console.warn(`Failed to load permission guide locale ${locale}:`, error)
      }
    }
  })

  const unsubscribeTheme = window.freefallPermissionGuide.onThemeChanged(applyTheme)

  window.addEventListener(
    'beforeunload',
    () => {
      unsubscribeLanguage()
      unsubscribeTheme()
    },
    { once: true }
  )
}

bootstrap().catch((error) => {
  console.error('Failed to bootstrap Freefall permission guide renderer:', error)
})

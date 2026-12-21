import { t } from 'nsh/i18n'

/**
 * Formats localized strings from DeepChat's shared locale catalogs for NSH:
 * unescapes Vue-i18n literal expressions like `{'@'}` and substitutes `%{var}` / `{var}` tokens.
 */
export function tr(key: string, vars?: Record<string, string | number>): string {
  let text = t(key as Parameters<typeof t>[0])
  if (!text) return key
  text = text.replace(/\{'([^']+)'\}/g, '$1')
  if (vars) {
    for (const [k, v] of Object.entries(vars)) {
      const val = String(v)
      text = text.replaceAll(`%{${k}}`, val).replaceAll(`{${k}}`, val)
    }
  }
  return text
}

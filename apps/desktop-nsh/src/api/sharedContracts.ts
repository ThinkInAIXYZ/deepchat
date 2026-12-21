import { z } from 'zod'
import { configGetLanguageRoute } from '../../../../src/shared/contracts/routes/config.routes'

let zodConfigured = false

export function ensureJitlessZod(): void {
  if (zodConfigured) {
    return
  }
  if (typeof z.config === 'function') {
    z.config({ jitless: true })
  }
  zodConfigured = true
}

export function validateSampleSharedContract(): {
  locale: string
  direction: 'auto' | 'ltr' | 'rtl'
} {
  ensureJitlessZod()
  const parsed = configGetLanguageRoute.output.parse({
    requestedLanguage: 'zh-CN',
    locale: 'zh-CN',
    direction: 'ltr'
  })
  return {
    locale: parsed.locale,
    direction: parsed.direction
  }
}

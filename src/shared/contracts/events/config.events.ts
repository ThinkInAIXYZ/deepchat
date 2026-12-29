import { type Revision, defineEventContract, type } from '../common'
import type {
  AcpAgentConfig,
  LanguageDirection,
  Prompt,
  ShortcutKeySetting,
  SystemPrompt,
  ThemeMode
} from '../domainSchemas'

export const configLanguageChangedEvent = defineEventContract({
  name: 'config.language.changed',
  payload: type<{
    requestedLanguage: string
    locale: string
    direction: LanguageDirection
    version: Revision
  }>()
})

export const configThemeChangedEvent = defineEventContract({
  name: 'config.theme.changed',
  payload: type<{
    theme: ThemeMode
    isDark: boolean
    version: Revision
  }>()
})

export const configSystemThemeChangedEvent = defineEventContract({
  name: 'config.systemTheme.changed',
  payload: type<{ isDark: boolean; version: Revision }>()
})

export const configFloatingButtonChangedEvent = defineEventContract({
  name: 'config.floatingButton.changed',
  payload: type<{ enabled: boolean; version: Revision }>()
})

export const configSyncSettingsChangedEvent = defineEventContract({
  name: 'config.syncSettings.changed',
  payload: type<{
    enabled: boolean
    folderPath: string
    version: Revision
  }>()
})

export const configDefaultProjectPathChangedEvent = defineEventContract({
  name: 'config.defaultProjectPath.changed',
  payload: type<{ path: string | null; version: Revision }>()
})

export const configAgentsChangedEvent = defineEventContract({
  name: 'config.agents.changed',
  payload: type<{
    enabled: boolean
    agents: AcpAgentConfig[]
    agentIds?: string[]
    version: Revision
  }>()
})

export const configShortcutKeysChangedEvent = defineEventContract({
  name: 'config.shortcutKeys.changed',
  payload: type<{ shortcuts: ShortcutKeySetting; version: Revision }>()
})

export const configSystemPromptsChangedEvent = defineEventContract({
  name: 'config.systemPrompts.changed',
  payload: type<{
    prompts: SystemPrompt[]
    defaultPromptId: string
    prompt: string
    version: Revision
  }>()
})

export const configCustomPromptsChangedEvent = defineEventContract({
  name: 'config.customPrompts.changed',
  payload: type<{ prompts: Prompt[]; version: Revision }>()
})

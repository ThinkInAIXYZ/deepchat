import { WEBROUTER_PRESET_DESCRIPTION, WEBROUTER_PRESET_NAME } from '@shared/mcpPresets'

type TranslateWithDefault = (key: string, defaultMessage: string) => string

// Presets that run as separate processes but ship translated display text. A preset
// matches only while it keeps its default description, so a custom server with the
// same name or an edited description keeps its own text.
const LOCALIZED_PRESET_DESCRIPTIONS = new Map([
  [WEBROUTER_PRESET_NAME, WEBROUTER_PRESET_DESCRIPTION]
])

export interface McpServerDisplayText {
  name: string
  description: string
}

export function getMcpServerDisplayText(
  t: TranslateWithDefault,
  server: { name: string; descriptions?: string },
  isBuiltIn: boolean
): McpServerDisplayText {
  const description = server.descriptions ?? ''
  const keyPrefix = isBuiltIn
    ? `mcp.inmemory.${server.name}`
    : LOCALIZED_PRESET_DESCRIPTIONS.get(server.name) === description
      ? `mcp.presets.${server.name}`
      : null

  if (!keyPrefix) {
    return { name: server.name, description }
  }

  return {
    name: t(`${keyPrefix}.name`, server.name),
    description: t(`${keyPrefix}.desc`, description)
  }
}

type TranslateWithDefault = (key: string, defaultMessage: string) => string

// Presets that run as separate processes but ship translated display text.
const LOCALIZED_PRESET_SERVERS = new Set(['webrouter'])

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
    : LOCALIZED_PRESET_SERVERS.has(server.name)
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

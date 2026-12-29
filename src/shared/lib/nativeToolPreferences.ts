import aliases from './disabledToolAliases.json'

const nativeNames: Readonly<Record<string, readonly string[]>> = aliases

// The old macOS plugin used this name in persisted session and agent tool preferences.
export function currentComputerUseToolName(name: string): string {
  return name.replace(/^deepchat_mcp_cua_/, 'deepchat_mcp_freefall_')
}

export function dimDisabledTools(names: readonly string[]): string[] {
  return [
    ...new Set(
      names.flatMap((name) =>
        Object.hasOwn(nativeNames, name) ? nativeNames[name] : [currentComputerUseToolName(name)]
      )
    )
  ].sort()
}

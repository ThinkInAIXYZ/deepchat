const nativeNames: Readonly<Record<string, readonly string[]>> = {
  process: ['exec_stop'],
  question: ['ask_user'],
  deepchat_question: ['ask_user'],
  cronjob: ['schedule'],
  deepchat_subagents: ['agent'],
  subagent_orchestrator: ['agent'],
  skill_list: ['skill'],
  skill_view: ['skill'],
  skill_run: ['skill'],
  apply_patch: ['write', 'edit'],
  str_replace_editor: ['read', 'write', 'edit']
}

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

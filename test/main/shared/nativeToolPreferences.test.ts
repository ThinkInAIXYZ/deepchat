import { describe, expect, it } from 'vitest'
import { currentComputerUseToolName, dimDisabledTools } from '@shared/lib/nativeToolPreferences'

describe('nativeToolPreferences canonicalization (T02)', () => {
  it('canonicalizes legacy exec_stop to process and preserves canonical process', () => {
    expect(dimDisabledTools(['process'])).toEqual(['process'])
    expect(dimDisabledTools(['exec_stop'])).toEqual(['process'])
    expect(dimDisabledTools(['exec_stop', 'read_file'])).toEqual(['process', 'read_file'])
    expect(dimDisabledTools(['process', 'exec_stop', 'read_file'])).toEqual([
      'process',
      'read_file'
    ])
  })

  it('maps legacy question, cronjob, subagent, and CUA names to canonical runtime names', () => {
    expect(dimDisabledTools(['question', 'deepchat_question'])).toEqual(['ask_user'])
    expect(dimDisabledTools(['cronjob'])).toEqual(['schedule'])
    expect(dimDisabledTools(['deepchat_subagents', 'subagent_orchestrator'])).toEqual(['agent'])
    expect(currentComputerUseToolName('deepchat_mcp_cua_click')).toBe('deepchat_mcp_freefall_click')
  })
})

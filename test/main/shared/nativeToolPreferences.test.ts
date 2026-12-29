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

  it('expands Electron restrictions into individually configurable desktop tools', () => {
    const disabled = dimDisabledTools([
      'str_replace_editor',
      'apply_patch',
      'read',
      'glob',
      'grep',
      'cdp_send',
      'get_browser_status'
    ])
    expect(disabled).toEqual([
      'edit_text',
      'find_files',
      'grep_search',
      'list_dir',
      'read_file',
      'write_file',
      'yo_browser_click',
      'yo_browser_evaluate',
      'yo_browser_get_content',
      'yo_browser_screenshot',
      'yo_browser_scroll',
      'yo_browser_type'
    ])
    expect(dimDisabledTools(['load_url'])).toEqual(['yo_browser_navigate'])
    expect(dimDisabledTools(disabled)).toEqual(disabled)
  })
})

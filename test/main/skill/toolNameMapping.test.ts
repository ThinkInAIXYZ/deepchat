import { describe, expect, it } from 'vitest'
import { normalizeSkillAllowedTools } from '@/skill/toolNameMapping'

describe('toolNameMapping', () => {
  it('keeps unknown names and emits warnings', () => {
    const result = normalizeSkillAllowedTools(['read_file', 'custom_tool', 'Read'])
    expect(result.tools).toEqual(['read', 'custom_tool'])
    expect(result.warnings.some((msg) => msg.includes('read_file -> read'))).toBe(true)
    expect(result.warnings.some((msg) => msg.includes('Unknown allowedTools entry'))).toBe(true)
  })

  it('recognizes built-in DeepChat settings tools', () => {
    const result = normalizeSkillAllowedTools([
      'deepchat_settings_toggle',
      'deepchat_settings_set_language',
      'deepchat_settings_set_theme',
      'deepchat_settings_set_font_size',
      'deepchat_settings_open'
    ])

    expect(result.tools).toEqual([
      'deepchat_settings_toggle',
      'deepchat_settings_set_language',
      'deepchat_settings_set_theme',
      'deepchat_settings_set_font_size',
      'deepchat_settings_open'
    ])
    expect(result.warnings).toEqual([])
  })
})

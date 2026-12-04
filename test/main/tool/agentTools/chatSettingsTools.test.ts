import { describe, expect, it, vi, beforeEach } from 'vitest'
import {
  ChatSettingsToolHandler,
  buildChatSettingsToolDefinitions,
  CHAT_SETTINGS_SKILL_NAME,
  CHAT_SETTINGS_TOOL_NAMES
} from '@/tool/agentTools/chatSettingsTools'

describe('ChatSettingsToolHandler', () => {
  const providerSettings = {
    getSetting: vi.fn(),
    setSetting: vi.fn(),
    setLanguage: vi.fn(),
    setTheme: vi.fn()
  } as any

  const desktopSettings = {
    getCopyWithCotEnabled: vi.fn(),
    getTheme: vi.fn(),
    setCopyWithCotEnabled: vi.fn(),
    setTheme: vi.fn()
  } as any

  const skillSettings = {
    isEnabled: vi.fn()
  } as any

  const skillService = {
    getActiveSkills: vi.fn()
  } as any

  const windowPresenter = {
    createSettingsWindow: vi.fn(),
    sendSettingsNavigation: vi.fn()
  } as any

  const buildHandler = () =>
    new ChatSettingsToolHandler({
      providerSettings,
      desktopSettings,
      skillSettings,
      skillService,
      windowRuntime: windowPresenter
    })

  beforeEach(() => {
    vi.clearAllMocks()
    desktopSettings.getCopyWithCotEnabled.mockReturnValue(true)
    desktopSettings.getTheme.mockReturnValue('dark')
    providerSettings.getSetting.mockReturnValue('chat')
    providerSettings.setTheme.mockResolvedValue(false)
    skillSettings.isEnabled.mockReturnValue(true)
    skillService.getActiveSkills.mockResolvedValue([CHAT_SETTINGS_SKILL_NAME])
    windowPresenter.createSettingsWindow.mockResolvedValue(1)
    windowPresenter.sendSettingsNavigation.mockReturnValue(true)
  })

  it('propagates dispatch commit failure without changing settings', async () => {
    const handler = buildHandler()
    const journalError = new Error('journal unavailable')
    const beforeMutation = vi.fn(() => {
      throw journalError
    })

    await expect(
      handler.setTheme({ theme: 'light' }, 'conv-1', [CHAT_SETTINGS_SKILL_NAME], beforeMutation)
    ).rejects.toBe(journalError)

    expect(beforeMutation).toHaveBeenCalledWith({ theme: 'light' })
    expect(desktopSettings.setTheme).not.toHaveBeenCalled()
  })
})

describe('buildChatSettingsToolDefinitions', () => {
  it('filters tool definitions by allowedTools', () => {
    const none = buildChatSettingsToolDefinitions([])
    expect(none).toHaveLength(0)

    const toggleOnly = buildChatSettingsToolDefinitions([CHAT_SETTINGS_TOOL_NAMES.toggle])
    expect(toggleOnly.map((def) => def.function.name)).toEqual([CHAT_SETTINGS_TOOL_NAMES.toggle])

    const both = buildChatSettingsToolDefinitions([
      CHAT_SETTINGS_TOOL_NAMES.toggle,
      CHAT_SETTINGS_TOOL_NAMES.open
    ])
    expect(both.map((def) => def.function.name).sort()).toEqual(
      [CHAT_SETTINGS_TOOL_NAMES.toggle, CHAT_SETTINGS_TOOL_NAMES.open].sort()
    )
  })
})

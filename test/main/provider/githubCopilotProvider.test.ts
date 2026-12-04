import { afterEach, describe, expect, it, vi } from 'vitest'
import { GithubCopilotProvider } from '../../../src/main/provider/providers/githubCopilotProvider'

import { getGitHubCopilotToken } from '../../../src/main/provider/auth/githubCopilotDeviceFlow'

vi.mock('../../../src/main/provider/auth/githubCopilotDeviceFlow', async (importOriginal) => ({
  ...(await importOriginal<
    typeof import('../../../src/main/provider/auth/githubCopilotDeviceFlow')
  >()),
  getGitHubCopilotToken: vi.fn()
}))

describe('GithubCopilotProvider request timeout', () => {
  afterEach(() => {
    vi.useRealTimers()
    vi.unstubAllGlobals()
    vi.resetAllMocks()
  })

  it('reuses a valid session and refreshes it after expiry', async () => {
    vi.useFakeTimers()
    const provider = Object.create(GithubCopilotProvider.prototype) as any
    provider.provider = { id: 'github-copilot', apiKey: 'oauth-token' }
    vi.mocked(getGitHubCopilotToken)
      .mockResolvedValueOnce({ token: 'first-session', expires_at: Date.now() / 1000 + 60 })
      .mockResolvedValueOnce({ token: 'second-session', expires_at: Date.now() / 1000 + 120 })

    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(getGitHubCopilotToken).toHaveBeenCalledOnce()

    await vi.advanceTimersByTimeAsync(60_000)
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(getGitHubCopilotToken).toHaveBeenCalledTimes(2)
  })

  it('preserves saved credentials and the original error when token exchange fails', async () => {
    const provider = Object.create(GithubCopilotProvider.prototype) as any
    provider.provider = { id: 'github-copilot', apiKey: 'oauth-token', enable: true }
    provider.fetchModels = vi.fn().mockResolvedValue([])
    provider.autoEnableModelsIfNeeded = vi.fn().mockResolvedValue(undefined)
    const message = 'GitHub Copilot token exchange failed: 403 Forbidden - request_id=ABCD:1234'
    vi.mocked(getGitHubCopilotToken).mockRejectedValueOnce(new Error(message))

    await provider.init()
    await expect(provider.check()).resolves.toEqual({ isOk: false, errorMsg: message })
    expect(provider.provider.apiKey).toBe('oauth-token')
    expect(getGitHubCopilotToken).toHaveBeenCalledOnce()
  })
})

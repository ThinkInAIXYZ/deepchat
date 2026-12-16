import { readFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'

const pluginWindow = window as Window & { deepchatPlugin?: unknown }

const flushPromises = async (): Promise<void> => {
  await new Promise((resolve) => setTimeout(resolve, 0))
}

async function openSettings(plugin: 'cua' | 'freefall'): Promise<void> {
  const directory = resolve(process.cwd(), 'plugins', plugin, 'settings')
  const [html, script] = await Promise.all([
    readFile(resolve(directory, 'index.html'), 'utf8'),
    readFile(resolve(directory, 'assets/index.js'), 'utf8')
  ])
  document.body.innerHTML = new DOMParser().parseFromString(html, 'text/html').body.innerHTML
  window.eval(`(() => {\n${script}\n})()`)
  await flushPromises()
}

const getDiagnosticRows = (): string[] =>
  Array.from(document.querySelectorAll('#diagnostics-rows .row')).map((row) =>
    Array.from(row.children)
      .map((child) => child.textContent ?? '')
      .join(':')
  )

describe('Computer Use plugin settings', () => {
  afterEach(() => {
    delete pluginWindow.deepchatPlugin
  })

  it.each([
    { missing: 'Screen Recording', screenRecording: 'denied', inputMonitoring: true },
    { missing: 'Input Monitoring', screenRecording: 'granted', inputMonitoring: false }
  ])('Freefall shows permission guidance when $missing is denied', async (permissions) => {
    pluginWindow.deepchatPlugin = {
      getStatus: vi.fn().mockResolvedValue({
        enabled: true,
        platform: 'darwin',
        arch: 'arm64',
        runtime: {
          state: 'installed',
          version: '1.0.0',
          command: '/mock/deepchat-freefall',
          helperAppPath: '/mock/DeepChat Freefall.app'
        },
        mcpServers: [{ serverId: 'freefall', enabled: true, running: false }]
      }),
      invokeAction: vi.fn().mockResolvedValue({
        ok: true,
        data: {
          accessibility: 'granted',
          screenRecording: permissions.screenRecording,
          diagnostics: { input_monitoring: permissions.inputMonitoring }
        }
      })
    }

    await openSettings('freefall')
    expect(document.getElementById('mcp-state')?.textContent).toBe('Ready on demand')
    document.getElementById('check')?.click()
    await flushPromises()

    expect(getDiagnosticRows()).toEqual([
      'Accessibility:Granted',
      `Screen Recording:${permissions.screenRecording === 'denied' ? 'Denied' : 'Granted'}`,
      `Input Monitoring:${permissions.inputMonitoring ? 'Granted' : 'Denied'}`
    ])
    expect(document.getElementById('message')?.textContent).toBe(
      'Grant the missing permissions, then check again.'
    )
    expect(document.getElementById('runtime-helper-app')?.textContent).toBe(
      '/mock/DeepChat Freefall.app'
    )
  })

  it('CUA shows Windows diagnostics and keeps PowerShell hints in the error details', async () => {
    pluginWindow.deepchatPlugin = {
      getStatus: vi.fn().mockResolvedValue({
        enabled: true,
        platform: 'win32',
        arch: 'x64',
        runtime: { state: 'installed', version: '0.19.2', command: 'C:\\mock\\cua-driver.exe' },
        mcpServers: [{ serverId: 'cua-driver', enabled: true, running: true }]
      }),
      invokeAction: vi.fn().mockResolvedValue({
        ok: false,
        error:
          'Command failed: deepchat-permission-probe --output status.json hint: PowerShell 5.1 strips quotes around JSON field names.'
      })
    }

    await openSettings('cua')
    expect(document.getElementById('diagnostics-title')?.textContent).toBe('Windows Diagnostics')
    document.getElementById('check')?.click()
    await flushPromises()

    expect(document.getElementById('message')?.textContent).toBe(
      'Permission status could not be read from this CUA build. Open setup, then check again.'
    )
    expect(document.getElementById('message-detail-text')?.textContent).toContain('PowerShell')
  })
})

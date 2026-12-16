import { readFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { expect, it, vi } from 'vitest'

it('checks permissions after Freefall is enabled from the plugin page', async () => {
  const root = resolve('plugins/freefall/settings')
  const html = await readFile(resolve(root, 'index.html'), 'utf8')
  document.body.innerHTML = new DOMParser().parseFromString(html, 'text/html').body.innerHTML
  const check = document.querySelector<HTMLButtonElement>('#check')!
  const guide = document.querySelector<HTMLButtonElement>('#guide')!
  const hint = document.getElementById('enable-first')!
  const status = { enabled: false, runtime: { state: 'ready' }, mcpServers: [] as object[] }
  const invokeAction = vi.fn().mockResolvedValue({ ok: true, data: {} })
  vi.stubGlobal('deepchatPlugin', { getStatus: async () => status, invokeAction })

  try {
    const script = await readFile(resolve(root, 'assets/index.js'), 'utf8')
    window.eval(`(() => {\n${script}\n})()`)
    await vi.waitFor(() => expect(hint.hidden).toBe(false))
    expect(check.disabled).toBe(true)
    expect(guide.disabled).toBe(true)
    check.click()
    guide.click()
    expect(invokeAction).not.toHaveBeenCalled()

    status.enabled = true
    status.mcpServers.push({ serverId: 'freefall', enabled: true })
    window.dispatchEvent(new Event('focus'))
    await vi.waitFor(() => expect(check.disabled).toBe(false))
    expect(guide.disabled).toBe(false)
    expect(hint.hidden).toBe(true)
    check.click()
    expect(invokeAction).toHaveBeenCalledWith('runtime.checkPermissions')
  } finally {
    vi.unstubAllGlobals()
  }
})

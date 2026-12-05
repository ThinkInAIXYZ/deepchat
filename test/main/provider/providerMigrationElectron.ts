import { rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { vi } from 'vitest'

export function createProviderMigrationElectron() {
  const userDataDir = join(tmpdir(), `deepchat-vitest-userdata-${process.pid}`)
  process.on('exit', () => {
    try {
      rmSync(userDataDir, { recursive: true, force: true })
    } catch {}
  })
  const electron = {
    app: {
      getName: vi.fn(() => 'DeepChat'),
      getPath: vi.fn((type: string) => (type === 'userData' ? userDataDir : '/mock/path')),
      getVersion: vi.fn(() => '0.0.0-test'),
      getLocale: vi.fn(() => 'en-US')
    },
    ipcMain: { on: vi.fn(), handle: vi.fn(), removeHandler: vi.fn() },
    nativeTheme: { shouldUseDarkColors: false },
    shell: { openPath: vi.fn() }
  }
  return { ...electron, default: electron }
}

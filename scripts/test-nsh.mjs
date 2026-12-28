import { spawnSync } from 'node:child_process'

if (process.platform === 'darwin') {
  process.env.DEEPCHAT_DISABLE_OS_KEYCHAIN = '1'
}

const result = spawnSync('nsh', ['test', 'apps/desktop-nsh', ...process.argv.slice(2)], {
  stdio: 'inherit'
})
if (result.error) throw result.error
process.exitCode = result.status ?? 1

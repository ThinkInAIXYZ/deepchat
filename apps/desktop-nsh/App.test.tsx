import { expect, open, test } from 'nsh/test'

test('switches locales across en-US, zh-CN, and ar-SA from single-source i18n', async () => {
  await using app = await open('./App.tsx', { platform: 'macos', width: 1100, height: 760 })

  await app.press('id:locale-zh-btn')
  await app.waitUntil(() => app.texts().includes('加载中...'))

  await app.press('id:locale-ar-btn')
  await app.waitUntil(() => !app.texts().includes('加载中...'))

  await app.press('id:locale-en-btn')
  await app.waitUntil(() => app.texts().includes('Loading...'))
  expect(app.texts().includes('Loading...')).toBe(true)
})

test('toggles dc-ui-nsh switch, opens confirm dialog, and pushes toast', async () => {
  await using app = await open('./App.tsx', { platform: 'macos', width: 1100, height: 760 })

  expect(app.texts().includes('switch:on')).toBe(true)
  await app.press('id:sample-switch')
  await app.waitUntil(() => app.texts().includes('switch:off'))

  await app.press('id:open-confirm-btn')
  await app.waitUntil(() => app.shows('id:sample-confirm-dialog'))

  await app.press('id:push-toast-btn')
  await app.waitUntil(() => app.texts().includes('Saved'))
})

test('validates shared zod v4 contracts in Release-hardened QuickJS with jitless mode', async () => {
  await using app = await open('./App.tsx', { platform: 'macos', width: 1100, height: 760 })

  await app.press('id:verify-zod-btn')
  await app.waitUntil(() => app.texts().includes('zh-CN:ltr'))
  expect(app.texts().includes('zh-CN:ltr')).toBe(true)
})

test('connects deepchat-native Rust modules and reused typed API clients in headless NSH', async () => {
  await using app = await open('./App.tsx', { platform: 'macos', width: 1100, height: 760 })

  await app.press('id:verify-native-btn')
  await app.waitUntil(() => app.texts().includes('native:ok'))
  expect(app.texts().includes('native:ok')).toBe(true)
})

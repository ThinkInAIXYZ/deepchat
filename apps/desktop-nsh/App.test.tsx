import { afterAll, expect, open, test } from 'nsh/test'

// B08: ensure any live Rust Core / dedicated browser started during headless tests is shut down cleanly.
afterAll(async () => {
  try {
    const bridge = await import('./src/api/bridge')
    if (bridge.coreStatus().state !== 'stopped') {
      await bridge.shutdownNshCore()
    }
  } catch {
    // Portable/offline test runner without a booted live core
  }
})

test('saving after a provider switch keeps the delayed model list with its owner', async () => {
  for (const id of ['aiapi-network', 'tokendance']) {
    await using app = await open('./src/TestProvidersPage.tsx', {
      platform: 'macos',
      width: 1200,
      height: 1300
    })
    const save = 'id:provider-save-btn'
    const oldRow = 'id:provider-toggle-model-first-model'
    const newRow = `id:provider-toggle-model-${id}-model`
    await app.waitUntil(() => app.shows(oldRow))
    await app.press(`id:provider-row-${id}`)
    expect(app.shows(oldRow)).toBe(false)
    expect(app.enabled(save)).toBe(false)
    await app.press('id:load-fields')
    await app.waitUntil(() => app.enabled(save))
    expect(app.shows(newRow)).toBe(false)
    await app.press(save)
    await app.press('id:finish-save')
    await app.waitUntil(() => app.shows(newRow))
    await app.press(newRow)
    expect(app.shows(`text:${id}/${id}-model`)).toBe(true)
  }
})

test('returning during a provider save restores the connection fields and enables Save', async () => {
  for (const id of ['aiapi-network', 'tokendance']) {
    await using app = await open('./src/TestProvidersPage.tsx', {
      platform: 'macos',
      width: 1200,
      height: 1300
    })
    const save = 'id:provider-save-btn'
    await app.press(`id:provider-row-${id}`)
    await app.press('id:load-fields')
    await app.waitUntil(() => app.enabled(save))
    await app.press(save)
    await app.press('id:provider-row-first')
    await app.press(`id:provider-row-${id}`)
    expect(app.value('id:provider-url-input')).toBe('')
    await app.press('id:finish-save')
    await app.waitUntil(() => app.enabled(save))
    expect(app.value('id:provider-url-input')).toBe(`https://example.com/${id}`)
    expect(app.value('id:provider-headers-input')).toContain(id)
    expect(app.value('id:provider-qps-input')).toBe('21')
  }
})

test('reflects saved modelStatusMap and renders refreshed and custom models without duplicates', async () => {
  await using app = await open('./src/TestProvidersPage.tsx', {
    platform: 'macos',
    width: 1200,
    height: 1300
  })

  await app.waitUntil(() => app.shows('id:provider-toggle-model-first-model'))
  await app.press('id:provider-row-catalog-status')
  await app.press('id:load-fields')
  await app.waitUntil(() => app.shows('id:provider-toggle-model-db-enabled'))
  await app.waitUntil(() => app.shows('text:reads:1'))
  expect(app.shows('id:provider-toggle-model-db-disabled')).toBe(true)
  expect(app.shows('id:provider-toggle-model-custom-one')).toBe(true)

  // db-enabled starts enabled from modelStatusMap -> toggling sends false and re-hydrates
  await app.press('id:provider-toggle-model-db-enabled')
  await app.waitUntil(() => app.shows('text:db-enabled:false'))
  await app.waitUntil(() => app.shows('text:reads:2'))

  // db-disabled starts disabled -> first toggle sends true, re-hydration keeps it enabled, second sends false
  await app.press('id:provider-toggle-model-db-disabled')
  await app.waitUntil(() => app.shows('text:db-enabled:false,db-disabled:true'))
  await app.waitUntil(() => app.shows('text:reads:3'))
  await app.press('id:provider-toggle-model-db-disabled')
  await app.waitUntil(() => app.shows('text:db-enabled:false,db-disabled:true,db-disabled:false'))
  await app.waitUntil(() => app.shows('text:reads:4'))

  // Refreshed providerModels take precedence over dbProviderModels and customModels override shared IDs without duplication
  await app.press('id:provider-row-refreshed-catalog')
  await app.waitUntil(() => app.shows('id:provider-toggle-model-remote-one'))
  expect(app.shows('id:provider-toggle-model-stale-db')).toBe(false)
  expect(app.shows('text:Custom Shared')).toBe(true)
  expect(app.shows('text:Base Shared')).toBe(false)
  expect(app.texts().filter((line) => line === 'shared-id')).toHaveLength(1)
})

test('uses the HIPS mark for the provider', async () => {
  const { resolveProviderIcon } = await import('./src/ui/ProviderIcon')
  const mark = await import('./assets/llm-icons/hips.svg')
  expect(resolveProviderIcon('hips')).toEqual({ src: mark.default })
})

test('uses the QuickSilver Pro color mark for the provider', async () => {
  const { resolveProviderIcon } = await import('./src/ui/ProviderIcon')
  const mark = await import('./assets/llm-icons/quicksilverpro.svg')
  expect(resolveProviderIcon('quicksilverpro')).toEqual({ src: mark.default })
})

test('uses the StochEdge color mark and prefers routed model families', async () => {
  const { resolveProviderIcon } = await import('./src/ui/ProviderIcon')
  const mark = await import('./assets/llm-icons/stochedge.svg')
  expect(resolveProviderIcon('stochedge')).toEqual({ src: mark.default })
  expect(resolveProviderIcon('stochedge', 'claude-opus-5-6').src).toBe(
    resolveProviderIcon('claude').src
  )
  expect(resolveProviderIcon('example-stochedge-model').src === mark.default).toBe(false)
})

test('uses the lxmone.xyz color mark for the provider', async () => {
  const { resolveProviderIcon } = await import('./src/ui/ProviderIcon')
  const mark = await import('./assets/llm-icons/lxmone.svg')
  expect(resolveProviderIcon('lxmone')).toEqual({ src: mark.default })
})

test('uses monochrome provider marks and prefers the routed model family', async () => {
  const { resolveProviderIcon: icon } = await import('./src/ui/ProviderIcon')
  for (const id of ['haryai', 'spicyapi']) {
    expect(icon(id).mono).toBe(true)
    expect(icon(id, `${id}/deepseek-v4.1-flash`).src).toBe(icon('deepseek').src)
    expect(icon(`example-${id}-model`).src === icon(id).src).toBe(false)
  }
  expect(icon('spicyapi/custom-model').src).toBe(icon('spicyapi').src)
})

test('creates a chat session, preserves per-session drafts, and sends a message with IME guard', async () => {
  await using app = await open('./src/TestApp.tsx', { platform: 'macos', width: 1200, height: 800 })

  // Create first session
  await app.press('id:sidebar-new-chat-btn')
  await app.type('id:chat-composer-input', 'Hello DeepChat NSH')

  // IME composition guard: composing text does not trigger send
  await app.compose('id:chat-composer-input', 'nihao')
  await app.compose('id:chat-composer-input', '')

  // Send message and verify user + assistant reply render in virtualized MessageList
  await app.press('id:composer-send-btn')
  await app.waitUntil(() => app.texts().some((line) => line.includes('Hello DeepChat NSH')))
  await app.waitUntil(() => app.texts().some((line) => line.includes('Echo (')))
  expect(app.texts().some((line) => line.includes('Echo ('))).toBe(true)
})

test('opens multi-window settings and toggles workspace panel and command palette', async () => {
  await using app = await open('./src/TestApp.tsx', { platform: 'macos', width: 1200, height: 800 })

  // Open settings window from sidebar footer gear (shared NSH engine!)
  await app.press('id:sidebar-settings-btn')
  await app.waitUntil(() => app.windowIds().includes('settings'))
  expect(app.windowIds().includes('settings')).toBe(true)

  // Open Spotlight / command palette from sidebar search and toggle workspace panel
  await app.press('id:sidebar-search-btn')
  await app.waitUntil(() => app.shows('id:global-command-palette'))
  await app.press('id:global-command-palette >> text:Workspace')
  await app.waitUntil(() => !app.shows('id:global-command-palette'))
  await app.waitUntil(() => app.shows('id:chat-side-panel'))

  // Toggle sidebar collapse -> expands cleanly to compact icon rail
  await app.press('id:toggle-sidebar-btn')
  expect(app.windowIds().includes('main')).toBe(true)
})

test('opens @ mention suggestions popover and supports keyboard navigation (ArrowDown, Tab, Escape)', async () => {
  await using app = await open('./src/TestApp.tsx', { platform: 'macos', width: 1200, height: 800 })

  // Click selection still works
  await app.type('id:chat-composer-input', '@work')
  await app.waitUntil(() => app.shows('id:composer-suggestion-popover'))
  await app.press('id:suggestion-item-mention-workspace')
  await app.waitUntil(() => !app.shows('id:composer-suggestion-popover'))

  // Escape dismisses slash/mention popover without dropping typed input
  await app.type('id:chat-composer-input', ' /')
  await app.waitUntil(() => app.shows('id:composer-suggestion-popover'))
  await app.keyboard.press('Escape')
  await app.waitUntil(() => !app.shows('id:composer-suggestion-popover'))

  // ArrowDown + Tab navigates and accepts a suggestion cleanly even after incremental query updates (B07)
  await app.type('id:chat-composer-input', ' @')
  await app.waitUntil(() => app.shows('id:composer-suggestion-popover'))
  await app.type('id:chat-composer-input', 's')
  await app.waitUntil(() => app.shows('id:composer-suggestion-popover'))
  await app.keyboard.press('ArrowDown')
  await app.keyboard.press('Tab')
  await app.waitUntil(() => !app.shows('id:composer-suggestion-popover'))

  // Escape dismisses @ mention after multi-character filtering without clearing input (B07)
  await app.type('id:chat-composer-input', ' @wo')
  await app.waitUntil(() => app.shows('id:composer-suggestion-popover'))
  await app.keyboard.press('Escape')
  await app.waitUntil(() => !app.shows('id:composer-suggestion-popover'))
  expect(app.value('id:chat-composer-input')).toContain('@wo')
})

test('opens workspace side panel, inspects Code and Diff views, and creates a native terminal tab', async () => {
  await using app = await open('./src/TestApp.tsx', { platform: 'macos', width: 1280, height: 820 })

  // Open workspace side panel from top-right folder-tree button on New Thread canvas
  await app.press('id:new-thread-workspace-toggle')
  await app.waitUntil(() => app.shows('id:chat-side-panel'))
  await app.waitUntil(() => app.shows('id:workspace-file-tree'))

  // Select a file in the virtualized tree to open Code view, then switch to Diff view
  await app.press('id:workspace-tree-node-App.tsx')
  await app.waitUntil(() => app.shows('id:workspace-code-editor'))

  await app.press('id:viewer-mode-diff-btn')
  await app.waitUntil(() => app.shows('id:workspace-diff-view'))
  await app.press('id:diff-layout-toggle-btn')
  expect(app.texts().some((line) => line.includes('Unified'))).toBe(true)

  // Switch to Terminal tab and create a native Terminal session
  await app.press('id:chat-side-panel >> text:Terminal')
  await app.waitUntil(() => app.shows('id:terminal-new-btn'))
  await app.press('id:terminal-new-btn')
  await app.waitUntil(() => app.shows('id:native-terminal-view'))
  expect(app.shows('id:native-terminal-view')).toBe(true)

  // Switch to External CDP Browser tab (zero bundled Chromium)
  await app.press('id:chat-side-panel >> text:Browser')
  await app.waitUntil(() => app.shows('id:external-browser-panel'))
  expect(app.texts().some((line) => line.includes('Zero Bundled Chromium'))).toBe(true)
})

test('opens settings window, navigates Providers and MCP, and guards unsaved edits', async () => {
  await using app = await open('./src/TestApp.tsx', { platform: 'macos', width: 1200, height: 800 })

  await app.press('id:sidebar-settings-btn')
  await app.waitUntil(() => app.windowIds().includes('settings'))
  await app.waitUntil(() => app.shows('id:settings-window-root'))

  // Navigate to Providers, add a custom provider, verify unsaved leave guard on masked API key edit
  await app.press('id:settings-nav-providers')
  await app.waitUntil(() => app.shows('id:providers-add-btn'))
  await app.press('id:providers-add-btn')
  await app.waitUntil(() => app.shows('id:new-provider-name-input'))
  await app.type('id:new-provider-name-input', 'Local Proxy')
  await app.press('id:add-provider-confirm-btn')
  await app.waitUntil(() => app.texts().some((line) => line.includes('Local Proxy')))

  // Trigger dirty state then navigate to MCP -> leave guard appears
  await app.type('id:provider-apikey-input', 'sk-secret-temp')
  await app.press('id:settings-nav-mcp')
  await app.waitUntil(() => app.texts().some((line) => line.includes('Discard unsaved changes?')))
  await app.press('text:Discard')
  await app.waitUntil(() => app.shows('id:mcp-global-switch'))
  expect(app.shows('id:mcp-add-server-btn')).toBe(true)
  expect(app.shows('id:mcp-server-detail-panel')).toBe(true)
  expect(app.shows('id:mcp-server-detail-switch')).toBe(true)
  expect(app.shows('id:mcp-server-toggle-run-btn')).toBe(false)
  expect(app.shows('id:mcp-detail-command-input')).toBe(true)

  // Verify M08 advanced settings pages (Memory content-free diagnostics + Dashboard Plot)
  await app.press('id:settings-nav-memory')
  await app.waitUntil(() => app.shows('id:memory-health-panel'))
  expect(app.texts().some((line) => line.includes('Degrade:'))).toBe(true)

  await app.press('id:settings-nav-knowledge')
  await app.waitUntil(() => app.shows('id:kb-add-btn'))
  expect(app.shows('id:kb-query-input')).toBe(true)

  await app.press('id:settings-nav-dashboard')
  await app.waitUntil(() => app.shows('id:usage-summary-panel'))
  expect(app.shows('id:dashboard-calendar-heatmap')).toBe(true)
  expect(app.shows('id:provider-breakdown-chart')).toBe(true)
  expect(app.shows('id:model-breakdown-chart')).toBe(true)
  expect(app.texts().some((line) => line.includes('Token usage'))).toBe(true)

  // Verify M10 nsh/updater card renders inside About page and reacts live to channel switches
  await app.press('id:settings-nav-about')
  await app.waitUntil(() => app.shows('id:nsh-updater-card'))
  expect(app.shows('id:updater-check-btn')).toBe(true)
  await app.press('id:about-update-channel-select')
  await app.waitUntil(() => app.texts().some((line) => line.includes('Beta')))
  await app.press('text:Beta')
  await app.press('id:updater-check-btn')
  await app.waitUntil(() => app.texts().some((line) => line.includes('(beta)')))
  await app.press('id:about-update-channel-select')
  await app.waitUntil(() => app.texts().some((line) => line.includes('Stable')))
  await app.press('text:Stable')
  await app.press('id:updater-check-btn')
  await app.waitUntil(() => app.texts().some((line) => line.includes('(stable)')))
})

test('opens Plugins & Skills Hub with platform gating and Trace Inspector timeline', async () => {
  await using app = await open('./src/TestApp.tsx', { platform: 'macos', width: 1200, height: 800 })

  // Plugins Hub (macOS shows Freefall, hides CUA)
  await app.press('id:sidebar-plugins-btn')
  await app.waitUntil(() => app.shows('id:plugins-hub-view'))
  expect(app.texts().some((line) => line.includes('Freefall'))).toBe(true)
  expect(app.texts().some((line) => line.includes('DeepChat CUA'))).toBe(false)

  // Close Plugins Hub and open Trace Inspector via Command Palette
  await app.keyboard.press('Escape')
  await app.waitUntil(() => !app.shows('id:plugins-hub-view'))
  await app.press('id:sidebar-search-btn')
  await app.waitUntil(() => app.shows('id:global-command-palette'))
  expect(app.texts().some((line) => line.includes('Tape Inspector'))).toBe(false)
  await app.press('id:global-command-palette >> text:Trace Inspector')
  await app.waitUntil(() => app.shows('id:tape-inspector-panel'))
  await app.press('id:tape-entry-2')
  expect(app.texts().some((line) => line.includes('context.assembly'))).toBe(true)
})

test('opens composer model picker, thinking effort, advanced config, and permission menus on press', async () => {
  await using app = await open('./src/TestApp.tsx', { platform: 'macos', width: 1200, height: 800 })

  // Model picker popover opens and switches selected model
  await app.press('id:composer-model-select')
  await app.waitUntil(() => app.shows('id:composer-model-popover'))
  await app.press('id:model-option-anthropic-claude-sonnet-4-5')
  await app.waitUntil(() => !app.shows('id:composer-model-popover'))
  expect(app.texts().some((line) => line.includes('Claude Sonnet 4.5'))).toBe(true)

  // Thinking effort popover opens and updates selection
  await app.press('id:composer-thinking-btn')
  await app.waitUntil(() => app.shows('id:composer-thinking-popover'))
  await app.press('id:thinking-option-high')
  await app.waitUntil(() => !app.shows('id:composer-thinking-popover'))

  // Advanced config popover opens and closes on Escape
  await app.press('id:composer-config-btn')
  await app.waitUntil(() => app.shows('id:composer-config-popover'))
  await app.keyboard.press('Escape')
  await app.waitUntil(() => !app.shows('id:composer-config-popover'))

  // Permission mode dropdown opens and lists all 3 permission modes
  await app.press('id:composer-permission-btn')
  await app.waitUntil(() => app.texts().some((line) => line.includes('Default')))
  expect(app.texts().some((line) => line.includes('Approve for me'))).toBe(true)
  expect(app.texts().some((line) => line.includes('Full access'))).toBe(true)
  await app.keyboard.press('Escape')
})

test('ACP approval exposes only the offered scopes and preserves the selected scope', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 760,
    storage: { 'deepchat.nsh.test.seedPendingPermission': 'acp' }
  })
  await app.waitUntil(() => app.shows('id:acp-permission-persistent'))
  expect(app.shows('id:native-permission-allow-appr-ls-1')).toBe(false)
  expect(app.shows('id:acp-permission-once')).toBe(true)
  expect(app.shows('text:Always allow')).toBe(true)
  await app.press('id:acp-permission-persistent')
  await app.waitUntil(() => !app.shows('id:chat-interaction-dock'))
  expect(app.shows('id:inline-permission-resolved-appr-ls-1 >> text:Always allow')).toBe(true)
})

test('shows sticky ChatInteractionDock for pending tool permissions and resolves denied state cleanly', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 760,
    storage: { 'deepchat.nsh.test.seedPendingPermission': '1' }
  })

  // Sticky dock auto-expands, hides composer, pauses thinking sweep, and shows command approval actions
  await app.waitUntil(() => app.shows('id:chat-interaction-dock-panel'))
  expect(app.shows('id:chat-composer-input')).toBe(false)
  expect(app.shows('id:message-streaming-indicator')).toBe(false)
  expect(app.shows('id:native-permission-deny-appr-ls-1')).toBe(true)
  expect(app.shows('id:native-permission-allow-appr-ls-1')).toBe(true)
  expect(app.shows('id:native-permission-remember-appr-ls-1')).toBe(true)
  expect(app.texts().some((line) => line.includes('exec'))).toBe(true)
  expect(app.texts().some((line) => line.includes('"command": "ls"'))).toBe(true)

  // Collapse to chip and expand back
  await app.press('id:chat-interaction-dock-collapse-btn')
  await app.waitUntil(() => app.shows('id:chat-interaction-dock-chip'))
  await app.press('id:chat-interaction-dock-expand-btn')
  await app.waitUntil(() => app.shows('id:chat-interaction-dock-panel'))

  // Denying dismisses dock, restores composer, and renders denied status (never granted)
  await app.press('id:native-permission-deny-appr-ls-1')
  await app.waitUntil(() => !app.shows('id:chat-interaction-dock'))
  await app.waitUntil(() => app.shows('id:chat-composer-input'))
  await app.waitUntil(() => app.shows('id:inline-permission-resolved-appr-ls-1'))
  expect(app.texts().some((line) => line.includes('Permission denied'))).toBe(true)
  expect(app.texts().some((line) => line.includes('Permission granted'))).toBe(false)
})

test('keeps user/assistant roles distinct and auto-scrolls to latest across multiple turns', async () => {
  await using app = await open('./src/TestApp.tsx', { platform: 'macos', width: 1200, height: 600 })

  await app.press('id:sidebar-new-chat-btn')
  for (let i = 1; i <= 6; i += 1) {
    const prompt = `Turn ${i} prompt message`
    await app.type('id:chat-composer-input', prompt)
    await app.press('id:composer-send-btn')
    await app.waitUntil(() =>
      app.texts().some((line) => line.includes(`Echo (`) && line.includes(prompt))
    )
  }

  // Final turn must remain scrolled into view and distinct from previous turns
  const visible = app.texts()
  expect(visible.some((line) => line.includes('Turn 6 prompt message'))).toBe(true)
  expect(
    visible.some((line) => line.includes('Echo (') && line.includes('Turn 6 prompt message'))
  ).toBe(true)
})

test('shows sweep-only pre-output indicator, expandable live ThinkBlock, and retry status', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 760,
    storage: { 'deepchat.nsh.test.seedStreamingProgress': '1' }
  })

  await app.waitUntil(() => app.shows('id:think-block-toggle-think-live-1'))
  await app.waitUntil(() => app.shows('id:retry-action-retry-1'))

  // Pre-output empty assistant card shows only the sweep indicator, never a fake unexpandable thinking timer
  expect(
    app.shows('id:message-assistant-test-sp-assistant-empty >> id:message-streaming-indicator')
  ).toBe(true)
  expect(app.shows('id:message-assistant-test-sp-assistant-empty >> text:Thinking')).toBe(false)
  expect(app.shows('id:message-assistant-test-sp-assistant-empty >> text:正在思考')).toBe(false)

  // Live retry action block renders attempt count and upstream reason
  const visibleTexts = app.texts()
  expect(visibleTexts.some((line) => line.includes('(2/4)'))).toBe(true)
  expect(visibleTexts.some((line) => line.includes('upstream 503'))).toBe(true)

  // Collapsed live ThinkBlock starts collapsed with timer, and expands on click to reveal reasoning text
  expect(app.shows('id:think-block-content-think-live-1')).toBe(false)
  await app.press('id:think-block-toggle-think-live-1')
  await app.waitUntil(() => app.shows('id:think-block-content-think-live-1'))
  await app.waitUntil(() => app.texts().some((line) => line.includes('Checking workspace files')))
})

test('centers the delete dialog and removes subsequent messages only after confirmation', async () => {
  await using app = await open('./src/TestApp.tsx', { platform: 'macos', width: 1200, height: 800 })

  await app.press('id:sidebar-new-chat-btn')
  await app.type('id:chat-composer-input', 'Message to delete')
  await app.press('id:composer-send-btn')
  await app.waitUntil(() =>
    app.texts().some((line) => line.includes('Echo (') && line.includes('Message to delete'))
  )

  await app.press('label:Delete message >> nth=1')
  await app.waitUntil(() => app.shows('id:delete-message-confirm-dialog-card'))

  const cardFrame = app.layout('id:delete-message-confirm-dialog-card')
  expect(cardFrame).not.toBeNull()
  // Dialog card must be centered vertically & horizontally in the 1200x800 window (never stuck at top y <= 40)
  expect(cardFrame!.y).toBeGreaterThan(220)
  expect(cardFrame!.y + cardFrame!.height).toBeLessThan(580)
  expect(cardFrame!.x).toBeGreaterThan(300)
  expect(cardFrame!.x + cardFrame!.width).toBeLessThan(900)

  // Clicking the backdrop outside the centered card closes the dialog cleanly
  await app.press('id:delete-message-confirm-dialog-backdrop', { position: { x: 40, y: 40 } })
  await app.waitUntil(() => !app.shows('id:delete-message-confirm-dialog-card'))

  await app.type('id:chat-composer-input', 'Later message')
  await app.press('id:composer-send-btn')
  await app.waitUntil(() =>
    app.texts().some((line) => line.includes('Echo (') && line.includes('Later message'))
  )
  await app.press('label:Delete message >> nth=1')
  await app.waitUntil(() => app.shows('id:delete-message-confirm-dialog-card'))
  expect(app.texts().some((line) => line.includes('all messages after it'))).toBe(true)
  await app.press('id:delete-message-confirm-dialog-card >> text:Delete message')
  await app.waitUntil(() => !app.shows('id:delete-message-confirm-dialog-card'))
  expect(app.texts().some((line) => line.includes('Later message'))).toBe(false)
})

test('pastes file URIs without polluting composer text and preserves genuine pasted text (S02 / R06)', async () => {
  await using app = await open('./src/TestApp.tsx', { platform: 'macos', width: 1200, height: 800 })

  await app.paste('id:chat-composer-input', {
    uris: ['file:///tmp/actual.txt', 'file:///tmp/icon.png']
  })
  await app.waitUntil(() => app.shows('id:composer-attachment-shelf'))
  await app.waitUntil(() => app.texts().some((line) => line.includes('actual.txt')))
  await app.waitUntil(() => app.texts().some((line) => line.includes('icon.png')))
  // S02: pasted file URIs must never leak local absolute paths into the message body
  expect(app.value('id:chat-composer-input')).toBe('')

  // Removing both attachments clears the shelf and leaves the empty draft unsendable
  await app.press('label:Remove actual.txt')
  await app.press('label:Remove icon.png')
  await app.waitUntil(() => !app.shows('id:composer-attachment-shelf'))
  expect(app.value('id:chat-composer-input')).toBe('')
  expect(app.enabled('id:composer-send-btn')).toBe(false)

  // Genuine user text copied alongside a file URI or pasted alone must still be inserted
  await app.paste('id:chat-composer-input', {
    text: 'Keep user caption',
    uris: ['file:///tmp/actual.txt']
  })
  await app.waitUntil(() => app.shows('id:composer-attachment-shelf'))
  await app.waitUntil(() => app.value('id:chat-composer-input') === 'Keep user caption')

  await app.paste('id:chat-composer-input', { text: ' + more' })
  await app.waitUntil(() => app.value('id:chat-composer-input') === 'Keep user caption + more')
})

test('renders bottom-right Toast notifications within viewport bounds on default and narrow windows (T10)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 800
  })

  const assertToastWithinViewport = async (expectedWidth: number, expectedHeight: number) => {
    await app.paste('id:chat-composer-input', {})
    await app.waitUntil(() => app.shows('id:toast-viewport-card'))
    await app.waitUntil(() => app.shows('label:Dismiss notification'))

    const viewportFrame = app.layout('id:toast-viewport')
    const cardFrame = app.layout('id:toast-viewport-card')
    const dismissFrame = app.layout('label:Dismiss notification')
    expect(viewportFrame).not.toBeNull()
    expect(cardFrame).not.toBeNull()
    expect(dismissFrame).not.toBeNull()

    const boundsWidth = viewportFrame!.width
    const boundsHeight = viewportFrame!.height
    expect(boundsWidth).toBeLessThanOrEqual(expectedWidth + 4)
    expect(boundsHeight).toBeLessThanOrEqual(expectedHeight + 4)

    // Toast card must stay completely inside the viewport with bottom-right margin (never clipped off right edge)
    expect(cardFrame!.width).toBeGreaterThan(200)
    expect(cardFrame!.width).toBeLessThanOrEqual(324)
    expect(cardFrame!.height).toBeGreaterThan(36)
    expect(cardFrame!.x).toBeGreaterThanOrEqual(0)
    expect(cardFrame!.y).toBeGreaterThanOrEqual(0)
    expect(cardFrame!.x + cardFrame!.width).toBeLessThanOrEqual(boundsWidth)
    expect(cardFrame!.y + cardFrame!.height).toBeLessThanOrEqual(boundsHeight)
    // Positioned in bottom-right quadrant with clean inset from right/bottom edges
    expect(cardFrame!.x).toBeGreaterThan(boundsWidth / 2 - 40)
    expect(cardFrame!.y).toBeGreaterThan(boundsHeight / 2)
    expect(boundsWidth - (cardFrame!.x + cardFrame!.width)).toBeGreaterThanOrEqual(8)

    // Dismiss button must also sit fully inside both the toast card and the window
    expect(dismissFrame!.x).toBeGreaterThanOrEqual(cardFrame!.x)
    expect(dismissFrame!.x + dismissFrame!.width).toBeLessThanOrEqual(
      cardFrame!.x + cardFrame!.width
    )
    expect(dismissFrame!.x + dismissFrame!.width).toBeLessThanOrEqual(boundsWidth)
    expect(dismissFrame!.y).toBeGreaterThanOrEqual(cardFrame!.y)
    expect(dismissFrame!.y + dismissFrame!.height).toBeLessThanOrEqual(boundsHeight)

    // Trigger a second toast to verify stacked toasts stay inside viewport bounds
    await app.paste('id:chat-composer-input', {})
    await app.waitUntil(() => app.layout('id:toast-viewport-card >> nth=1') !== null)
    const stackedCard0 = app.layout('id:toast-viewport-card >> nth=0')
    const stackedCard1 = app.layout('id:toast-viewport-card >> nth=1')
    expect(stackedCard0).not.toBeNull()
    expect(stackedCard1).not.toBeNull()
    for (const frame of [stackedCard0!, stackedCard1!]) {
      expect(frame.x).toBeGreaterThanOrEqual(0)
      expect(frame.y).toBeGreaterThanOrEqual(0)
      expect(frame.x + frame.width).toBeLessThanOrEqual(boundsWidth)
      expect(frame.y + frame.height).toBeLessThanOrEqual(boundsHeight)
    }

    // Pressing Dismiss notification closes stacked toasts cleanly
    await app.press('label:Dismiss notification >> nth=1')
    await app.waitUntil(() => app.layout('id:toast-viewport-card >> nth=1') === null)
    await app.press('label:Dismiss notification')
    await app.waitUntil(() => !app.shows('id:toast-viewport-card'))
  }

  // Default 1200x800 desktop window
  await assertToastWithinViewport(1200, 800)

  // Narrowed window (AppShell main window minSize is 880x600 on macOS AppKit)
  await app.setViewport(880, 620)
  await assertToastWithinViewport(880, 620)
})

test('localizes BrowserPanel toolbar and empty states in zh-CN across CDP and Quick WebView modes (T15)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1280,
    height: 820
  })

  // Switch runtime locale to Simplified Chinese via Settings -> General
  await app.press('id:sidebar-settings-btn')
  await app.waitUntil(() => app.windowIds().includes('settings'))
  await app.waitUntil(() => app.shows('id:settings-window-root'))
  await app.press('id:settings-nav-common')
  await app.waitUntil(() => app.shows('id:settings-locale-select'))
  await app.press('id:settings-locale-select')
  await app.waitUntil(() => app.shows('id:settings-locale-select-list'))
  await app.scroll('id:settings-locale-select-list', 600)
  await app.waitUntil(() => app.shows('id:settings-locale-select-list'))
  await app.waitUntil(() => app.texts().some((line) => line.includes('简体中文 (zh-CN)')))
  await app.press('id:settings-locale-select-option-zh-CN')
  await app.waitUntil(() => app.texts().some((line) => line.includes('语言')))
  await app.press('text:返回对话')
  await app.waitUntil(() => !app.windowIds().includes('settings'))

  await app.press('id:new-thread-workspace-toggle')
  await app.waitUntil(() => app.shows('id:chat-side-panel'))
  await app.press('id:chat-side-panel >> text:浏览器')
  await app.waitUntil(() => app.shows('id:external-browser-panel'))

  const cdpTexts = app.texts()
  expect(cdpTexts.some((line) => line.includes('外部 CDP'))).toBe(true)
  expect(cdpTexts.some((line) => line.includes('快速 WebView'))).toBe(true)
  expect(cdpTexts.some((line) => line.includes('零内置 Chromium'))).toBe(true)
  expect(cdpTexts.some((line) => line.includes('前往'))).toBe(true)
  expect(cdpTexts.some((line) => line.includes('暂停'))).toBe(true)
  expect(cdpTexts.some((line) => line.includes('外部 Chrome / Edge CDP 已就绪'))).toBe(true)
  expect(cdpTexts.some((line) => line.includes('Zero Bundled Chromium'))).toBe(false)
  expect(cdpTexts.some((line) => line.includes('External Chrome / Edge CDP Ready'))).toBe(false)

  // Pause toggles to localized Resume
  await app.press('id:browser-pause-btn')
  await app.waitUntil(() => app.texts().some((line) => line.includes('恢复')))

  // Invalid URL surfaces localized Toast notification
  await app.clear('id:browser-url-input')
  await app.type('id:browser-url-input', 'invalid-url')
  await app.press('id:browser-go-btn')
  await app.waitUntil(() =>
    app.texts().some((line) => line.includes('请输入有效的 http:// 或 https:// 网址'))
  )
  await app.press('label:Dismiss notification')
  await app.waitUntil(() => !app.shows('id:toast-viewport-card'))

  // Switch to Quick WebView mode and verify localized toolbar
  await app.press('id:external-browser-panel >> text:快速 WebView')
  await app.waitUntil(() => !app.shows('id:browser-pause-btn'))
  expect(app.texts().some((line) => line.includes('前往'))).toBe(true)
})

test('constrains CDP preview image inside external-browser-panel without blocking composer send across default, narrow, expand, and restore (U02)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 800,
    storage: { 'deepchat.nsh.test.seedBrowserFrame': '1' }
  })

  await app.press('id:new-thread-workspace-toggle')
  await app.waitUntil(() => app.shows('id:chat-side-panel'))
  await app.press('id:chat-side-panel >> text:Browser')
  await app.waitUntil(() => app.shows('id:browser-cdp-frame-image'))

  const assertFrameInsidePanel = async () => {
    await app.waitUntil(() => {
      const panel = app.layout('id:external-browser-panel')
      const img = app.layout('id:browser-cdp-frame-image')
      if (!panel || !img) return false
      return (
        img.width > 0 &&
        img.height > 0 &&
        img.x >= panel.x - 1 &&
        img.x + img.width <= panel.x + panel.width + 1 &&
        img.y >= panel.y - 1 &&
        img.y + img.height <= panel.y + panel.height + 1
      )
    })

    const panel = app.layout('id:external-browser-panel')!
    const img = app.layout('id:browser-cdp-frame-image')!
    expect(img.x).toBeGreaterThanOrEqual(panel.x - 1)
    expect(img.x + img.width).toBeLessThanOrEqual(panel.x + panel.width + 1)
    expect(img.y).toBeGreaterThanOrEqual(panel.y - 1)
    expect(img.y + img.height).toBeLessThanOrEqual(panel.y + panel.height + 1)
  }

  // Default 1200x800 layout: frame stays strictly inside panel and clear of composer-send-btn
  await assertFrameInsidePanel()
  const panelDefault = app.layout('id:external-browser-panel')!
  const imgDefault = app.layout('id:browser-cdp-frame-image')!
  const sendBtn = app.layout('id:composer-send-btn')!
  expect(imgDefault.x).toBeGreaterThanOrEqual(sendBtn.x + sendBtn.width)
  expect(imgDefault.width).toBeLessThan(panelDefault.width)

  // Expand to fullscreen -> frame grows inside expanded panel without overflowing
  await app.press('id:sidepanel-fullscreen-btn')
  await assertFrameInsidePanel()
  const expandedPanel = app.layout('id:external-browser-panel')!
  const expandedImg = app.layout('id:browser-cdp-frame-image')!
  expect(expandedPanel.width).toBeGreaterThan(panelDefault.width + 100)
  expect(expandedImg.width).toBeGreaterThan(imgDefault.width)

  // Restore from fullscreen -> frame shrinks back inside default panel
  await app.press('id:sidepanel-fullscreen-btn')
  await assertFrameInsidePanel()

  // Narrow window -> frame stays strictly inside narrow panel and clear of composer-send-btn
  await app.setViewport(880, 620)
  await assertFrameInsidePanel()
  const narrowImg = app.layout('id:browser-cdp-frame-image')!
  const narrowSendBtn = app.layout('id:composer-send-btn')!
  expect(narrowImg.x).toBeGreaterThanOrEqual(narrowSendBtn.x + narrowSendBtn.width)

  // Composer input and send button remain unobstructed and clickable while CDP preview is open
  await app.type('id:chat-composer-input', 'Only reply QA-611')
  await app.press('id:composer-send-btn')
  await app.waitUntil(() => app.texts().some((line) => line.includes('Only reply QA-611')))
  await app.waitUntil(() => app.texts().some((line) => line.includes('Echo (')))
})

test('preserves independent URLs and mid-edit drafts when switching between External CDP and Quick WebView (U05)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 800,
    storage: { 'deepchat.nsh.test.seedBrowserFrame': '1' }
  })

  await app.press('id:new-thread-workspace-toggle')
  await app.waitUntil(() => app.shows('id:chat-side-panel'))
  await app.press('id:chat-side-panel >> text:Browser')
  await app.waitUntil(() => app.shows('id:browser-cdp-frame-image'))

  expect(app.value('id:browser-url-input')).toBe('http://127.0.0.1:4123/page.html')
  expect(app.texts().some((line) => line.includes('QA Test Page A'))).toBe(true)

  // Switch to Quick WebView, navigate to /other.html
  await app.press('id:external-browser-panel >> text:Quick WebView')
  await app.waitUntil(() => app.shows('id:browser-webview-url'))
  await app.clear('id:browser-url-input')
  await app.type('id:browser-url-input', 'http://127.0.0.1:4123/other.html')
  await app.press('id:browser-go-btn')
  await app.waitUntil(
    () => app.value('id:browser-url-input') === 'http://127.0.0.1:4123/other.html'
  )
  expect(app.texts().some((line) => line.includes('http://127.0.0.1:4123/other.html'))).toBe(true)

  // Switch back to External CDP -> must restore CDP URL (/page.html), NOT WebView URL (/other.html)
  await app.press('id:external-browser-panel >> text:External CDP')
  await app.waitUntil(() => app.shows('id:browser-cdp-frame-image'))
  expect(app.value('id:browser-url-input')).toBe('http://127.0.0.1:4123/page.html')
  expect(app.texts().some((line) => line.includes('QA Test Page A'))).toBe(true)

  // Mid-edit draft in CDP is preserved independently of WebView's URL and mid-edit draft
  await app.clear('id:browser-url-input')
  await app.type('id:browser-url-input', 'https://draft-cdp.example')
  await app.press('id:external-browser-panel >> text:Quick WebView')
  await app.waitUntil(() => app.shows('id:browser-webview-url'))
  expect(app.value('id:browser-url-input')).toBe('http://127.0.0.1:4123/other.html')

  await app.clear('id:browser-url-input')
  await app.type('id:browser-url-input', 'https://draft-webview.example')
  await app.press('id:external-browser-panel >> text:External CDP')
  await app.waitUntil(() => app.shows('id:browser-cdp-frame-image'))
  expect(app.value('id:browser-url-input')).toBe('https://draft-cdp.example')
})

test('preserves straight ASCII quotes and double-dashes on type and paste in composer input without smart-punctuation substitution (R07)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 800
  })

  const pasted = '{"name":"paste"} --help <p style="color:red">Hello</p>'
  await app.paste('id:chat-composer-input', { text: pasted })
  await app.waitUntil(() => app.value('id:chat-composer-input') === pasted)
  expect(app.value('id:chat-composer-input')).toBe(pasted)

  const typed = '{"name":"typed"} --version'
  await app.clear('id:chat-composer-input')
  await app.type('id:chat-composer-input', typed)
  await app.waitUntil(() => app.value('id:chat-composer-input') === typed)
  expect(app.value('id:chat-composer-input')).toBe(typed)

  const explicitSmart = '“smart” — dash'
  await app.clear('id:chat-composer-input')
  await app.type('id:chat-composer-input', explicitSmart)
  await app.waitUntil(() => app.value('id:chat-composer-input') === explicitSmart)
  expect(app.value('id:chat-composer-input')).toBe(explicitSmart)
})

test('keeps composer config popover inside viewport bounds across window sizes and filters models via model search (R21 / R25)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 800
  })

  await app.press('id:composer-config-btn')
  await app.waitUntil(() => app.shows('id:composer-config-popover'))

  for (const [w, h] of [
    [1200, 800],
    [960, 660],
    [880, 600]
  ] as const) {
    await app.setViewport(w, h)
    await app.waitUntil(() => {
      const box = app.layout('id:composer-config-popover')
      return Boolean(box && box.height > 80 && box.y >= 0 && box.y + box.height <= h + 1)
    })
    const box = app.layout('id:composer-config-popover')!
    expect(box.y).toBeGreaterThanOrEqual(0)
    expect(box.y + box.height).toBeLessThanOrEqual(h + 1)
  }

  // Close config popover and verify model search filtering works identically on default and macOS AppKit hosts (R25)
  await app.press('id:composer-config-btn')
  await app.waitUntil(() => !app.shows('id:composer-config-popover'))
  await app.setViewport(1200, 800)
  await app.waitUntil(() => (app.layout('id:composer-model-select')?.y ?? 0) > 400)

  await app.press('id:composer-model-select')
  await app.waitUntil(() => {
    const popover = app.layout('id:composer-model-popover')
    const search = app.layout('id:composer-model-search')
    return Boolean(
      popover &&
        popover.width > 200 &&
        popover.height > 120 &&
        search &&
        search.width > 100 &&
        search.height > 10
    )
  })

  await app.clear('id:composer-model-search')
  await app.type('id:composer-model-search', 'NotFound922')
  await app.waitUntil(() => app.value('id:composer-model-search') === 'NotFound922')
  await app.waitUntil(() => !app.shows('id:model-option-openai-gpt-5'))
  expect(app.shows('id:model-option-anthropic-claude-sonnet-4-5')).toBe(false)

  await app.clear('id:composer-model-search')
  await app.type('id:composer-model-search', 'Claude')
  await app.waitUntil(() => app.value('id:composer-model-search') === 'Claude')
  await app.waitUntil(() => app.shows('id:model-option-anthropic-claude-sonnet-4-5'))
  expect(app.shows('id:model-option-openai-gpt-5')).toBe(false)

  await app.clear('id:composer-model-search')
  await app.paste('id:composer-model-search', { text: 'GPT' })
  await app.waitUntil(() => app.value('id:composer-model-search') === 'GPT')
  await app.waitUntil(() => app.shows('id:model-option-openai-gpt-5'))
  expect(app.shows('id:model-option-anthropic-claude-sonnet-4-5')).toBe(false)

  // U05: repeated open/close + model search across default, narrow, and restored widths
  // with native vibrancy & glass both ON and OFF.
  await app.keyboard.press('Escape')
  await app.waitUntil(() => !app.shows('id:composer-model-popover'))

  for (const [materialLabel, expectedChecked] of [
    ['glass-on', 'true'],
    ['glass-off', 'false']
  ] as const) {
    if (materialLabel === 'glass-off') {
      await app.keyboard.press('Meta+,')
      await app.waitUntil(() => app.shows('id:native-material-switch'))
      await app.press('id:native-material-switch')
      await app.waitUntil(
        () => app.accessibility('id:native-material-switch')?.checked === expectedChecked
      )
      await app.press('text:Back to chat')
      await app.waitUntil(() => !app.windowIds().includes('settings'))
      // Retarget pointer to main window after closing the secondary Settings window before setViewport
      await app.hover('id:composer-config-btn')
    }

    for (const [w, h, query] of [
      [1200, 800, 'Claude'],
      [880, 600, 'GPT'],
      [1200, 800, 'NotFound']
    ] as const) {
      const waitStep = async (step: string, predicate: () => boolean) => {
        try {
          await app.waitUntil(predicate)
        } catch (err) {
          const searchVal = app.shows('id:composer-model-search')
            ? app.value('id:composer-model-search')
            : '<unmounted>'
          throw new Error(
            `[U05 ${materialLabel} ${w}x${h} query=${query}] ${step} timed out ` +
              `(modelPopover=${app.shows('id:composer-model-popover')}, ` +
              `configPopover=${app.shows('id:composer-config-popover')}, ` +
              `searchVal=${JSON.stringify(searchVal)}): ${err instanceof Error ? err.message : String(err)}`
          )
        }
      }

      await app.setViewport(w, h)
      await app.press('id:composer-config-btn')
      await waitStep('open config popover inside viewport', () => {
        const box = app.layout('id:composer-config-popover')
        return Boolean(
          box && box.width > 200 && box.height > 80 && box.y >= 0 && box.y + box.height <= h + 1
        )
      })
      await app.press('id:composer-config-btn')
      await waitStep('close config popover', () => !app.shows('id:composer-config-popover'))

      await app.press('id:composer-model-select')
      await waitStep('open model search popover', () => {
        const box = app.layout('id:composer-model-search')
        return Boolean(box && box.width > 100 && box.height > 10)
      })
      await waitStep(
        'clear previous search on open',
        () => app.value('id:composer-model-search') === ''
      )
      await app.type('id:composer-model-search', query)
      await waitStep(
        'apply typed model search query',
        () => app.value('id:composer-model-search') === query
      )
      if (query === 'Claude') {
        await waitStep('show Claude option', () =>
          app.shows('id:model-option-anthropic-claude-sonnet-4-5')
        )
      } else if (query === 'GPT') {
        await waitStep('show GPT option', () => app.shows('id:model-option-openai-gpt-5'))
      } else {
        await waitStep(
          'hide unmatched models for NotFound',
          () => !app.shows('id:model-option-openai-gpt-5')
        )
      }
      await app.keyboard.press('Escape')
      await waitStep(
        'close model popover on Escape while search input focused',
        () => !app.shows('id:composer-model-popover')
      )
    }
  }
})

test('keeps sidepanel tabs, controls, and browser URL bar usable at narrow widths and normalizes bare domains (R24 / W23 / W24)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 700,
    storage: {
      'deepchat.nsh.test.seedBrowserFrame': '1'
    }
  })

  await app.press('id:new-thread-workspace-toggle')
  await app.waitUntil(() => app.shows('id:chat-side-panel'))
  await app.press('id:sidepanel-tab-browser')
  await app.waitUntil(() => app.shows('id:browser-url-input'))

  for (const w of [1200, 1100, 1024, 960, 880]) {
    await app.setViewport(w, 700)
    await app.waitUntil(() => {
      const panel = app.layout('id:chat-side-panel')
      const browserTab = app.layout('id:sidepanel-tab-browser')
      const expandBtn = app.layout('id:sidepanel-fullscreen-btn')
      const closeBtn = app.layout('id:sidepanel-close-btn')
      const urlInput = app.layout('id:browser-url-input')
      if (!panel || !browserTab || !expandBtn || !closeBtn || !urlInput) return false
      return (
        expandBtn.width >= 24 &&
        closeBtn.width >= 24 &&
        closeBtn.x + closeBtn.width <= panel.x + panel.width + 1 &&
        browserTab.x + browserTab.width <= expandBtn.x + 1 &&
        urlInput.width >= 120
      )
    })
  }

  // W24: bare domain normalization in both External CDP and Quick WebView, while non-HTTP schemes remain blocked
  await app.clear('id:browser-url-input')
  await app.type('id:browser-url-input', 'example.com/docs?q=1')
  await app.press('id:browser-go-btn')
  await app.waitUntil(() => app.value('id:browser-url-input') === 'https://example.com/docs?q=1')

  await app.clear('id:browser-url-input')
  await app.type('id:browser-url-input', 'javascript:alert(1)')
  await app.press('id:browser-go-btn')
  await app.waitUntil(() => app.shows('id:toast-viewport'))

  await app.press('id:external-browser-panel >> text:Quick WebView')
  await app.waitUntil(() => app.shows('id:browser-webview-url'))
  await app.clear('id:browser-url-input')
  await app.type('id:browser-url-input', '  example.com  ')
  await app.press('id:browser-go-btn')
  await app.waitUntil(() => app.value('id:browser-url-input') === 'https://example.com/')
  expect(app.texts().some((line) => line.includes('https://example.com/'))).toBe(true)

  // Verify Expand / Restore / Close all remain clickable at 880w
  await app.press('id:sidepanel-fullscreen-btn')
  await app.waitUntil(() => (app.layout('id:chat-side-panel')?.width ?? 0) > 500)
  await app.press('id:sidepanel-fullscreen-btn')
  await app.waitUntil(() => (app.layout('id:chat-side-panel')?.width ?? 999) < 400)
  await app.press('id:sidepanel-close-btn')
  await app.waitUntil(() => !app.shows('id:chat-side-panel'))
})

test('supports chat search shortcuts with consistent close cleanup and aligns settings overview keywords (R22 / R23)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 800
  })

  // Create a chat session with 2 matching messages
  await app.type('id:chat-composer-input', 'probe alpha one')
  await app.press('id:composer-send-btn')
  await app.waitUntil(() => app.texts().some((line) => line.includes('Echo (')))

  await app.type('id:chat-composer-input', 'probe alpha two')
  await app.press('id:composer-send-btn')
  await app.waitUntil(() => app.texts().filter((line) => line.includes('probe alpha')).length >= 2)

  // R22: Meta+F opens search, Enter steps forward, Shift+Enter steps backward, Escape closes & clears
  await app.keyboard.press('Meta+f')
  await app.waitUntil(() => app.shows('id:chat-search-input'))
  await app.type('id:chat-search-input', 'alpha')
  await app.waitUntil(() => app.texts().includes('1 / 4') || app.texts().includes('1 / 2'))
  const initialCount = app.texts().find((line) => /^1 \/ \d+$/.test(line))!
  const total = Number(initialCount.split('/')[1].trim())
  expect(total).toBeGreaterThanOrEqual(2)

  await app.keyboard.press('Enter')
  await app.waitUntil(() => app.texts().includes(`2 / ${total}`))

  await app.keyboard.press('Shift+Enter')
  await app.waitUntil(() => app.texts().includes(`1 / ${total}`))

  await app.keyboard.press('Escape')
  await app.waitUntil(() => !app.shows('id:chat-search-bar'))

  // Reopen via magnifying glass -> previous query must be cleared; closing via magnifying glass must also clear
  await app.press('id:chat-search-btn')
  await app.waitUntil(() => app.shows('id:chat-search-input'))
  expect(app.value('id:chat-search-input')).toBe('')
  await app.type('id:chat-search-input', 'alpha')
  await app.waitUntil(() => app.texts().includes(`1 / ${total}`))
  await app.press('id:chat-search-btn')
  await app.waitUntil(() => !app.shows('id:chat-search-bar'))
  await app.press('id:chat-search-btn')
  await app.waitUntil(() => app.shows('id:chat-search-input'))
  expect(app.value('id:chat-search-input')).toBe('')
  await app.keyboard.press('Escape')
  await app.waitUntil(() => !app.shows('id:chat-search-bar'))

  // R23: Settings overview search matches shared navigation keywords and does not map debug to Dashboard
  await app.press('id:sidebar-settings-btn')
  await app.waitUntil(() => app.shows('id:settings-overview-search'))

  for (const [query, expectedLabel] of [
    ['工作区', 'Environments'],
    ['anthropic', 'Providers'],
    ['人格', 'Memory'],
    ['提醒', 'Scheduled'],
    ['webhook', 'Hooks'],
    ['keybinding', 'Shortcuts']
  ] as const) {
    await app.clear('id:settings-overview-search')
    await app.type('id:settings-overview-search', query)
    await app.waitUntil(() =>
      app.shows(`id:settings-overview-search-results >> text:${expectedLabel}`)
    )
    expect(app.shows(`id:settings-overview-search-results >> text:${expectedLabel}`)).toBe(true)
  }

  await app.clear('id:settings-overview-search')
  await app.type('id:settings-overview-search', 'debug')
  await app.waitUntil(() => app.shows('id:settings-overview-search-empty'))
  expect(app.shows('id:settings-overview-search-results')).toBe(false)
})

test('localizes terminal, subagents, and git diff controls in zh-CN and keeps dirty CodePane toolbar non-overlapping across 1200, 1024, and 880 widths (R26 / R27)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1280,
    height: 820
  })

  // Switch runtime locale to Simplified Chinese via Settings -> General (works identically on default and macOS AppKit)
  await app.press('id:sidebar-settings-btn')
  await app.waitUntil(() => app.windowIds().includes('settings'))
  await app.waitUntil(() => app.shows('id:settings-window-root'))
  await app.press('id:settings-nav-common')
  await app.waitUntil(() => {
    const box = app.layout('id:settings-locale-select')
    return Boolean(box && box.width > 50 && box.height > 10)
  })
  await app.press('id:settings-locale-select')
  await app.waitUntil(() => app.shows('id:settings-locale-select-list'))
  await app.scroll('id:settings-locale-select-list', 600)
  await app.waitUntil(() => app.shows('id:settings-locale-select-list'))
  await app.waitUntil(() => app.texts().some((line) => line.includes('简体中文 (zh-CN)')))
  await app.press('id:settings-locale-select-option-zh-CN')
  await app.waitUntil(() => app.texts().some((line) => line.includes('语言')))
  await app.press('text:返回对话')
  await app.waitUntil(() => !app.windowIds().includes('settings'))

  // Open sidepanel and check R26 Terminal + Subagents Chinese localization
  await app.press('id:new-thread-workspace-toggle')
  await app.waitUntil(() => app.shows('id:chat-side-panel'))

  await app.press('id:sidepanel-tab-terminal')
  await app.waitUntil(() => app.shows('id:terminal-new-btn'))
  const termTexts = app.texts()
  expect(termTexts.some((line) => line.includes('暂无活跃终端'))).toBe(true)
  expect(termTexts.some((line) => line.includes('新建终端'))).toBe(true)
  expect(termTexts.some((line) => line.includes('No active terminal'))).toBe(false)

  await app.press('id:sidepanel-tab-delegation')
  await app.waitUntil(() => app.texts().some((line) => line.includes('实时子任务')))
  const delTexts = app.texts()
  expect(delTexts.some((line) => line.includes('暂无进行中的子任务'))).toBe(true)
  expect(delTexts.some((line) => line.includes('Live Delegations'))).toBe(false)

  // Open workspace file App.tsx -> check R26 Git Diff Chinese controls
  await app.press('id:sidepanel-tab-workspace')
  await app.waitUntil(() => app.shows('id:workspace-tree-node-App.tsx'))
  await app.press('id:workspace-tree-node-App.tsx')
  await app.waitUntil(() => app.shows('id:workspace-code-editor'))

  await app.press('id:viewer-mode-diff-btn')
  await app.waitUntil(() => app.shows('id:diff-layout-toggle-btn'))
  const diffTexts = app.texts()
  expect(diffTexts.some((line) => line.includes('并排'))).toBe(true)
  expect(diffTexts.some((line) => line.includes('忽略空白'))).toBe(true)
  expect(diffTexts.some((line) => line.includes('Ignore WS'))).toBe(false)
  await app.press('id:diff-layout-toggle-btn')
  await app.waitUntil(() => app.texts().some((line) => line.includes('统一')))

  // R27: switch to Code edit mode, make file dirty, and verify zero overlap & visible buttons at 1200, 1024, and 880
  await app.press('id:viewer-mode-code-btn')
  await app.waitUntil(() => app.shows('id:code-pane-readonly-toggle'))
  await app.press('id:code-pane-readonly-toggle')
  await app.type('id:workspace-code-editor', 'EXTRA')
  await app.waitUntil(() => app.shows('id:code-pane-dirty-badge'))
  await app.waitUntil(() => app.shows('id:code-pane-save-btn'))

  for (const w of [1200, 1024, 880]) {
    await app.setViewport(w, 700)
    await app.waitUntil(() => {
      const panel = app.layout('id:chat-side-panel')
      const badge = app.layout('id:code-pane-dirty-badge')
      const insertBtn = app.layout('id:code-pane-insert-btn')
      const revertBtn = app.layout('id:code-pane-revert-btn')
      const saveBtn = app.layout('id:code-pane-save-btn')
      const toggleBtn = app.layout('id:code-pane-readonly-toggle')
      if (!panel || !badge || !insertBtn || !revertBtn || !saveBtn || !toggleBtn) return false
      const boxes = [badge, insertBtn, revertBtn, saveBtn, toggleBtn]
      const allInside = boxes.every(
        (b) =>
          b.width > 0 &&
          b.height > 0 &&
          b.x >= panel.x - 1 &&
          b.x + b.width <= panel.x + panel.width + 1
      )
      const badgeDisjointFromInsert =
        badge.y + badge.height <= insertBtn.y + 1 ||
        insertBtn.y + insertBtn.height <= badge.y + 1 ||
        badge.x + badge.width <= insertBtn.x + 1 ||
        insertBtn.x + insertBtn.width <= badge.x + 1
      return allInside && badgeDisjointFromInsert
    })
  }

  // Clicking read-only toggle while dirty at 880w triggers unsaved-changes confirm dialog cleanly
  await app.press('id:code-pane-readonly-toggle')
  await app.waitUntil(() => app.shows('id:workspace-unsaved-guard-dialog'))
  await app.keyboard.press('Escape')
  await app.waitUntil(() => !app.shows('id:workspace-unsaved-guard-dialog'))
  expect(app.shows('id:code-pane-dirty-badge')).toBe(true)
})

test('renders fenced mermaid and infographic bodies from real TextView without losing source text (U01)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 900,
    storage: { 'deepchat.nsh.test.seedDiagrams': '1' }
  })

  const expectedMermaid = ['flowchart LR', '    A[Earth] --> B[Moon]', '    B --> C[Mars]'].join(
    '\n'
  )
  const expectedInfographic = ['title FruitCount', 'Apples 92', 'Pears 55'].join('\n')

  // Supported Mermaid card renders 3 nodes & 2 edges (never false empty-mermaid notice)
  await app.waitUntil(() => app.shows('id:mermaid-block-u01-diagrams-blk >> nth=0'))
  await app.waitUntil(() => app.texts().some((line) => line.includes('3 · 2')))
  expect(
    app.texts().some((line) => line.includes('Diagram type "Mermaid" is shown in source view'))
  ).toBe(false)

  // Toggle supported Mermaid source view -> preserves exact newlines & indentation, and Copy writes raw source
  await app.press('id:mermaid-source-toggle-u01-diagrams-blk >> nth=0')
  await app.waitUntil(() => app.texts().some((line) => line.includes('A[Earth] --> B[Moon]')))
  expect(app.texts().some((line) => line.includes('    A[Earth] --> B[Moon]'))).toBe(true)
  expect(app.texts().some((line) => line.includes('    B --> C[Mars]'))).toBe(true)

  await app.press('id:mermaid-copy-btn-u01-diagrams-blk >> nth=0')
  await app.waitUntil(() => app.clipboard()?.includes('flowchart LR') ?? false)
  expect(app.clipboard()).toBe(expectedMermaid)

  // Expand dialog opens sandboxed preview window cleanly
  await app.press('id:mermaid-expand-btn-u01-diagrams-blk >> nth=0')
  await app.waitUntil(() => app.windowIds().includes('artifact-preview'))
  expect(app.shows('id:artifact-preview-webview')).toBe(true)
  await app.window('artifact-preview').pressClose()
  await app.waitUntil(() => !app.windowIds().includes('artifact-preview'))

  // Infographic card parses title FruitCount, shows source body, and copies exact raw text
  await app.waitUntil(() => app.shows('id:infographic-block-u01-diagrams-blk'))
  expect(app.texts().some((line) => line.includes('FruitCount'))).toBe(true)
  if (!app.shows('id:infographic-source-text-u01-diagrams-blk')) {
    await app.press('id:infographic-source-toggle-u01-diagrams-blk')
  }
  await app.waitUntil(() => app.shows('id:infographic-source-text-u01-diagrams-blk'))
  expect(app.texts().some((line) => line.includes('title FruitCount'))).toBe(true)
  expect(app.texts().some((line) => line.includes('Apples 92'))).toBe(true)
  expect(app.texts().some((line) => line.includes('Pears 55'))).toBe(true)

  await app.press('id:infographic-copy-btn-u01-diagrams-blk')
  await app.waitUntil(() => app.clipboard()?.includes('title FruitCount') ?? false)
  expect(app.clipboard()).toBe(expectedInfographic)

  // Unsupported Mermaid diagram type still shows its raw source body (never empty)
  expect(app.texts().some((line) => line.includes('sankey-beta'))).toBe(true)
  expect(app.texts().some((line) => line.includes('    Alpha,Beta,12'))).toBe(true)
})

test('localizes first-launch WelcomeView onboarding copy, errors, and starter prompts in zh-CN and en-US (U02)', async () => {
  {
    await using app = await open('./src/TestApp.tsx', {
      platform: 'macos',
      width: 1200,
      height: 820,
      locale: 'zh-CN',
      storage: {
        'deepchat.nsh.test.seedOnboarding': '1',
        'deepchat.nsh.test.locale': 'zh-CN'
      }
    })

    await app.waitUntil(() => app.shows('id:welcome-view'))
    await app.waitUntil(() => app.texts().some((line) => line.includes('欢迎使用 DeepChat')))
    const zhTexts = app.texts()
    expect(zhTexts.some((line) => line.includes('欢迎使用 DeepChat'))).toBe(true)
    expect(zhTexts.some((line) => line.includes('配置你的第一个模型服务商'))).toBe(true)
    expect(zhTexts.some((line) => line.includes('配置服务商'))).toBe(true)
    expect(zhTexts.some((line) => line.includes('使用 ChatGPT 登录'))).toBe(true)
    expect(zhTexts.some((line) => line.includes('跳过并进入对话'))).toBe(true)
    expect(zhTexts.some((line) => line.includes('审查代码变更或项目结构'))).toBe(true)
    expect(zhTexts.some((line) => line.includes('试用示例'))).toBe(true)

    // No hardcoded English onboarding labels should remain in zh-CN
    expect(zhTexts.some((line) => line.includes('Welcome to DeepChat'))).toBe(false)
    expect(zhTexts.some((line) => line.includes('Configure Providers'))).toBe(false)
    expect(zhTexts.some((line) => line.includes('Skip to Chat'))).toBe(false)
    expect(zhTexts.some((line) => line.includes('Try prompt'))).toBe(false)

    // OAuth error copy when Core is unavailable must also be localized in zh-CN
    await app.press('id:onboarding-chatgpt-oauth-btn')
    await app.waitUntil(() =>
      app.texts().some((line) => line.includes('核心运行时尚不可用，请先重新连接核心服务。'))
    )

    // Clicking a Chinese starter prompt dismisses onboarding and injects localized Chinese text into composer
    await app.press('id:onboarding-starter-prompt-code-review')
    await app.waitUntil(() => app.shows('id:chat-composer-input'))
    expect(app.value('id:chat-composer-input')).toBe(
      '分析当前工作区的架构，并列出最值得优先重构的关键点。'
    )
  }

  {
    await using app = await open('./src/TestApp.tsx', {
      platform: 'macos',
      width: 1200,
      height: 820,
      locale: 'en-US',
      storage: {
        'deepchat.nsh.test.seedOnboarding': '1',
        'deepchat.nsh.test.locale': 'en-US'
      }
    })

    await app.waitUntil(() => app.shows('id:welcome-view'))
    await app.waitUntil(() => app.texts().some((line) => line.includes('Welcome to DeepChat')))
    expect(app.texts().some((line) => line.includes('Welcome to DeepChat'))).toBe(true)
    expect(app.texts().some((line) => line.includes('Configure Providers'))).toBe(true)
    expect(app.texts().some((line) => line.includes('Skip to Chat'))).toBe(true)

    await app.press('id:onboarding-starter-prompt-code-review')
    await app.waitUntil(() => app.shows('id:chat-composer-input'))
    expect(app.value('id:chat-composer-input')).toBe(
      'Analyze the architecture of this workspace and highlight key refactoring priorities.'
    )
  }
})

test('localizes Trace Inspector controls in zh-CN and preserves active filter across locale switches (U04)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 820
  })

  await app.press('id:sidebar-search-btn')
  await app.waitUntil(() => app.shows('id:global-command-palette'))
  await app.press('id:global-command-palette >> text:Trace Inspector')
  await app.waitUntil(() => app.shows('id:tape-inspector-panel'))

  // Start in English, verify English controls & localized Trace Inspector title without "Tape"
  expect(app.texts().some((line) => line.includes('Trace Inspector'))).toBe(true)
  expect(app.texts().some((line) => /\btape\b/i.test(line))).toBe(false)
  expect(app.texts().some((line) => line.includes('Refresh'))).toBe(true)
  expect(app.texts().some((line) => line.includes('Export Trace'))).toBe(true)
  expect(app.texts().some((line) => line.includes('Errors only'))).toBe(true)
  expect(app.texts().some((line) => line.includes('user.prompt'))).toBe(true)
  expect(app.texts().some((line) => line.includes('context.assembly'))).toBe(true)

  // Activate Context filter -> keeps context.assembly and filters out user.prompt
  await app.press('id:tape-filter-context')
  await app.waitUntil(() => !app.shows('id:tape-entry-1'))
  expect(app.shows('id:tape-entry-2')).toBe(true)

  // Switch UI language to zh-CN via Meta+, Settings window while Tape Inspector stays open -> active filter must not reset
  await app.keyboard.press('Meta+,')
  await app.waitUntil(() => app.windowIds().includes('settings'))
  await app.waitUntil(() => app.shows('id:settings-window-root'))
  await app.waitUntil(() => app.shows('id:settings-locale-select'))
  await app.press('id:settings-locale-select')
  await app.waitUntil(() => app.shows('id:settings-locale-select-list'))
  await app.scroll('id:settings-locale-select-list', 600)
  await app.waitUntil(() => app.shows('id:settings-locale-select-list'))
  await app.waitUntil(() => app.texts().some((line) => line.includes('简体中文 (zh-CN)')))
  await app.press('id:settings-locale-select-option-zh-CN')
  await app.waitUntil(() => app.texts().some((line) => line.includes('语言')))
  await app.press('text:返回对话')
  await app.waitUntil(() => !app.windowIds().includes('settings'))

  await app.waitUntil(() => app.texts().some((line) => line.includes('导出追踪')))
  const zhTexts = app.texts()
  expect(zhTexts.some((line) => line.includes('追踪检查器'))).toBe(true)
  expect(zhTexts.some((line) => /\btape\b|磁带/i.test(line))).toBe(false)
  expect(zhTexts.some((line) => line.includes('刷新'))).toBe(true)
  expect(zhTexts.some((line) => line.includes('全部'))).toBe(true)
  expect(zhTexts.some((line) => line.includes('工具调用'))).toBe(true)
  expect(zhTexts.some((line) => line.includes('仅显示错误'))).toBe(true)
  expect(zhTexts.some((line) => line.includes('Refresh'))).toBe(false)
  expect(zhTexts.some((line) => line.includes('Export Trace'))).toBe(false)
  expect(zhTexts.some((line) => line.includes('Errors Only'))).toBe(false)
  // Active filter stayed on `context` after language switch, and raw technical identifiers remain intact
  expect(app.shows('id:tape-entry-1')).toBe(false)
  expect(app.shows('id:tape-entry-2')).toBe(true)
  expect(zhTexts.some((line) => line.includes('context.assembly'))).toBe(true)

  // U06: switch back to English via Settings language dropdown scroll and verify filter still holds
  await app.keyboard.press('Meta+,')
  await app.waitUntil(() => app.windowIds().includes('settings'))
  await app.waitUntil(() => app.shows('id:settings-locale-select'))
  await app.press('id:settings-locale-select')
  await app.waitUntil(() => app.shows('id:settings-locale-select-list'))
  await app.scroll('id:settings-locale-select-list', 200)
  await app.waitUntil(() => app.shows('id:settings-locale-select-list'))
  await app.scroll('id:settings-locale-select-list', -200)
  await app.waitUntil(() => app.shows('id:settings-locale-select-list'))
  await app.waitUntil(() => app.shows('id:settings-locale-select-option-en-US'))
  await app.press('id:settings-locale-select-option-en-US')
  await app.waitUntil(() => app.texts().some((line) => line.includes('Language')))
  await app.press('text:Back to chat')
  await app.waitUntil(() => !app.windowIds().includes('settings'))
  await app.waitUntil(() => app.texts().some((line) => line.includes('Export Trace')))
  expect(app.shows('id:tape-entry-1')).toBe(false)
  expect(app.shows('id:tape-entry-2')).toBe(true)
})

test('preserves URI-based multi-file paste in both orders with exact count, filenames, and accompanying text (R06 URI)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 800
  })

  // Text-first URI paste without accompanying text
  await app.paste('id:chat-composer-input', {
    uris: ['file:///tmp/sample.txt', 'file:///tmp/init.png']
  })
  await app.waitUntil(() => app.shows('id:composer-attachment-shelf'))
  await app.waitUntil(() => app.shows('label:Remove sample.txt'))
  await app.waitUntil(() => app.shows('label:Remove init.png'))
  expect(app.count('label:Remove sample.txt')).toBe(1)
  expect(app.count('label:Remove init.png')).toBe(1)
  expect(app.texts().some((line) => line.includes('sample.txt'))).toBe(true)
  expect(app.texts().some((line) => line.includes('init.png'))).toBe(true)
  expect(app.value('id:chat-composer-input')).toBe('')

  await app.press('label:Remove sample.txt')
  await app.press('label:Remove init.png')
  await app.waitUntil(() => !app.shows('id:composer-attachment-shelf'))

  // Text-first URI paste WITH accompanying text
  await app.paste('id:chat-composer-input', {
    text: 'Text-first caption',
    uris: ['file:///tmp/sample.txt', 'file:///tmp/init.png']
  })
  await app.waitUntil(() => app.shows('id:composer-attachment-shelf'))
  await app.waitUntil(() => app.shows('label:Remove sample.txt'))
  await app.waitUntil(() => app.shows('label:Remove init.png'))
  expect(app.value('id:chat-composer-input')).toBe('Text-first caption')

  await app.clear('id:chat-composer-input')
  await app.press('label:Remove sample.txt')
  await app.press('label:Remove init.png')
  await app.waitUntil(() => !app.shows('id:composer-attachment-shelf'))

  // Image-first URI paste WITH accompanying text
  await app.paste('id:chat-composer-input', {
    text: 'Image-first caption',
    uris: ['file:///tmp/init.png', 'file:///tmp/sample.txt']
  })
  await app.waitUntil(() => app.shows('id:composer-attachment-shelf'))
  await app.waitUntil(() => app.shows('label:Remove init.png'))
  await app.waitUntil(() => app.shows('label:Remove sample.txt'))
  expect(app.count('label:Remove init.png')).toBe(1)
  expect(app.count('label:Remove sample.txt')).toBe(1)
  expect(app.value('id:chat-composer-input')).toBe('Image-first caption')

  await app.clear('id:chat-composer-input')
  await app.press('label:Remove init.png')
  await app.press('label:Remove sample.txt')
  await app.waitUntil(() => !app.shows('id:composer-attachment-shelf'))
})

test('documents and verifies raw file-bytes paste host delivery boundary without masking missing URI files (R06 bytes)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 800
  })

  const pasteFilesWithFallback = async (
    relativeFromAppDir: string[],
    extra?: { text?: string }
  ) => {
    try {
      await app.paste('id:chat-composer-input', {
        ...extra,
        files: relativeFromAppDir.map((p) => `apps/desktop-nsh/${p}`)
      })
    } catch {
      await app.paste('id:chat-composer-input', {
        ...extra,
        files: relativeFromAppDir
      })
    }
  }

  // Raw file-bytes paste boundary:
  // - Portable NSH headless runner delivers every raw `File` blob with its original filename.
  // - macOS AppKit NSPasteboard host (`test_paste`) only places the image bitmap on NSPasteboard,
  //   so mixed raw `files` delivers a single anonymous `image.png` (real Finder multi-file copy uses `uris`).
  await pasteFilesWithFallback(['nsh.json', 'assets/logo-dark.png'])
  await app.waitUntil(() => app.shows('id:composer-attachment-shelf'))
  await app.waitUntil(
    () => app.shows('label:Remove nsh.json') || app.shows('label:Remove image.png')
  )
  const appkitBitmapOnlyHost =
    app.shows('label:Remove image.png') && !app.shows('label:Remove nsh.json')

  if (!appkitBitmapOnlyHost) {
    // Portable runner: strictly assert both files, exact filenames, both orders, caption, and duplicate handling
    await app.waitUntil(() => app.shows('label:Remove logo-dark.png'))
    expect(app.count('label:Remove nsh.json')).toBe(1)
    expect(app.count('label:Remove logo-dark.png')).toBe(1)
    expect(app.value('id:chat-composer-input')).toBe('')

    await app.press('label:Remove nsh.json')
    await app.press('label:Remove logo-dark.png')
    await app.waitUntil(() => !app.shows('id:composer-attachment-shelf'))

    await pasteFilesWithFallback(['assets/logo-dark.png', 'nsh.json'], {
      text: 'Check both pasted files'
    })
    await app.waitUntil(() => app.shows('id:composer-attachment-shelf'))
    await app.waitUntil(() => app.shows('label:Remove logo-dark.png'))
    await app.waitUntil(() => app.shows('label:Remove nsh.json'))
    expect(app.value('id:chat-composer-input')).toBe('Check both pasted files')

    // Duplicate filename pasted again keeps distinct attachment chips without dropping either
    await pasteFilesWithFallback(['nsh.json'])
    await app.waitUntil(() => app.texts().filter((line) => line === 'nsh.json').length >= 2)
    expect(app.texts().filter((line) => line === 'nsh.json').length).toBe(2)
  } else {
    // macOS AppKit NSPasteboard host boundary: assert exact single anonymous bitmap delivery
    // without fabricating missing non-image files, plus clean removal and preserved accompanying text.
    expect(app.count('label:Remove image.png')).toBe(1)
    expect(app.shows('label:Remove nsh.json')).toBe(false)
    expect(app.shows('label:Remove logo-dark.png')).toBe(false)
    expect(app.value('id:chat-composer-input')).toBe('')

    await app.press('label:Remove image.png')
    await app.waitUntil(() => !app.shows('id:composer-attachment-shelf'))

    await pasteFilesWithFallback(['assets/logo-dark.png', 'nsh.json'], {
      text: 'AppKit bitmap caption'
    })
    await app.waitUntil(() => app.shows('id:composer-attachment-shelf'))
    expect(app.shows('label:Remove image.png')).toBe(true)
    expect(app.value('id:chat-composer-input')).toBe('AppKit bitmap caption')
    await app.press('label:Remove image.png')
    await app.waitUntil(() => !app.shows('id:composer-attachment-shelf'))
  }
})

test('localizes and deduplicates MCP builtin API key warnings and updates Code mode copy across zh-CN and en-US (U07 / T14)', async () => {
  for (const spec of [
    {
      locale: 'zh-CN',
      statusRequired: '需要 API 密钥',
      statusConfigured: '凭据已配置',
      hintFragment: 'env.apiKey',
      emptyErrFragment: '请先输入 env.apiKey',
      placeholderErrFragment: '占位符',
      codeDescFragment: '子任务委派',
      forbiddenCodeDesc: 'JavaScript'
    },
    {
      locale: 'en-US',
      statusRequired: 'API key required',
      statusConfigured: 'Credential configured',
      hintFragment: 'Enter a valid API key for env.apiKey',
      emptyErrFragment: 'Enter an API key for env.apiKey',
      placeholderErrFragment: 'placeholder',
      codeDescFragment: 'multi-agent delegation',
      forbiddenCodeDesc: 'JavaScript'
    }
  ] as const) {
    await using app = await open('./src/TestApp.tsx', {
      platform: 'macos',
      width: 1200,
      height: 820,
      locale: spec.locale,
      storage: { 'deepchat.nsh.test.locale': spec.locale }
    })

    // T14: Code mode accurately describes multi-agent delegation, branching, goal tracking, and approvals
    await app.press('id:composer-config-btn')
    await app.waitUntil(() => app.shows('id:tool-mode-option-code'))
    await app.press('id:tool-mode-option-code')
    await app.waitUntil(() => app.texts().some((line) => line.includes(spec.codeDescFragment)))
    expect(app.texts().some((line) => line.includes(spec.forbiddenCodeDesc))).toBe(false)
    await app.keyboard.press('Escape')
    await app.waitUntil(() => !app.shows('id:composer-config-popover'))

    // U07: Open MCP Settings -> Bocha Search and verify initial, validation failure, save, and clear states
    await app.press('id:sidebar-settings-btn')
    await app.waitUntil(() => app.windowIds().includes('settings'))
    await app.waitUntil(() => app.shows('id:settings-nav-mcp'))
    await app.press('id:settings-nav-mcp')
    await app.waitUntil(() => app.shows('id:mcp-server-row-bochaSearch'))
    await app.press('id:mcp-server-row-bochaSearch')
    await app.waitUntil(() => app.shows('id:mcp-builtin-apikey-status-badge'))
    await app.waitUntil(() => app.shows('id:mcp-builtin-apikey-missing-hint'))

    // 1. Initial unconfigured state: concise status pill + single actionable hint, never repeated twice
    const initTexts = app.texts()
    expect(initTexts.filter((line) => line.includes('API key required (env.apiKey)')).length).toBe(
      0
    )
    expect(initTexts.some((line) => line === spec.statusRequired)).toBe(true)
    expect(initTexts.some((line) => line.includes(spec.hintFragment))).toBe(true)
    expect(app.shows('id:mcp-builtin-apikey-verify-result')).toBe(false)

    // 2. Empty save validation: localized feedback appears once and supersedes generic missing hint
    await app.press('id:mcp-builtin-apikey-save-btn')
    await app.waitUntil(() => app.shows('id:mcp-builtin-apikey-verify-result'))
    expect(app.shows('id:mcp-builtin-apikey-missing-hint')).toBe(false)
    expect(app.texts().some((line) => line.includes(spec.emptyErrFragment))).toBe(true)
    expect(app.texts().some((line) => line.includes('API key required (env.apiKey)'))).toBe(false)

    // Placeholder validation: localized placeholder error appears once
    await app.type('id:mcp-builtin-apikey-input', 'your_api_key')
    await app.press('id:mcp-builtin-apikey-save-btn')
    await app.waitUntil(() =>
      app.texts().some((line) => line.includes(spec.placeholderErrFragment))
    )
    expect(app.shows('id:mcp-builtin-apikey-missing-hint')).toBe(false)

    // 3. Save valid key: configured badge shown, hint & validation error both cleared
    await app.clear('id:mcp-builtin-apikey-input')
    await app.type('id:mcp-builtin-apikey-input', 'sk-qa-valid-1234')
    await app.press('id:mcp-builtin-apikey-save-btn')
    await app.waitUntil(() => app.texts().some((line) => line === spec.statusConfigured))
    expect(app.shows('id:mcp-builtin-apikey-missing-hint')).toBe(false)
    expect(app.shows('id:mcp-builtin-apikey-verify-result')).toBe(false)

    // 4. Clear key: returns cleanly to initial empty state with single hint and no stale validation feedback
    await app.press('id:mcp-builtin-apikey-clear-btn')
    await app.waitUntil(() => app.texts().some((line) => line === spec.statusRequired))
    await app.waitUntil(() => app.shows('id:mcp-builtin-apikey-missing-hint'))
    expect(app.shows('id:mcp-builtin-apikey-verify-result')).toBe(false)
    expect(
      app.texts().filter((line) => line.includes('API key required (env.apiKey)')).length
    ).toBe(0)
  }
})

test('toggles native vibrancy & Liquid Glass preference in General Settings and persists to Storage', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 800
  })

  await app.keyboard.press('Meta+,')
  await app.waitUntil(() => app.windowIds().includes('settings'))
  await app.waitUntil(() => app.shows('id:settings-window-root'))
  await app.waitUntil(() => app.shows('id:native-material-switch'))
  expect(app.texts().some((line) => line.includes('Native vibrancy & glass'))).toBe(true)
  expect(app.accessibility('id:native-material-switch')?.checked).toBe('true')

  // Toggle off -> classic solid matte persisted to Storage
  await app.press('id:native-material-switch')
  await app.waitUntil(() => app.accessibility('id:native-material-switch')?.checked === 'false')
  await app.waitUntil(() => app.storage()['deepchat.nativeMaterialEnabled'] === '0')

  // Toggle back on -> native vibrancy & Liquid Glass persisted to Storage
  await app.press('id:native-material-switch')
  await app.waitUntil(() => app.accessibility('id:native-material-switch')?.checked === 'true')
  await app.waitUntil(() => app.storage()['deepchat.nativeMaterialEnabled'] === '1')
})

test('renders clean localized interrupted ask_user and permission recovery without Denied or raw reason codes (T21)', async () => {
  for (const spec of [
    {
      locale: 'en-US',
      interrupted: 'Interrupted',
      questionReason: 'App closed before your answer.',
      permissionReason: 'App closed before permission was resolved.',
      genericReason: 'Response was interrupted before completion.',
      permissionDenied: 'Permission denied',
      questionRejected: 'Rejected'
    },
    {
      locale: 'zh-CN',
      interrupted: '已中断',
      questionReason: '等待回答时应用已关闭。',
      permissionReason: '等待权限确认时应用已关闭。',
      genericReason: '回复在完成前已中断。',
      permissionDenied: '权限已拒绝',
      questionRejected: '已拒绝'
    }
  ] as const) {
    await using app = await open('./src/TestApp.tsx', {
      platform: 'macos',
      width: 1200,
      height: 820,
      locale: spec.locale,
      storage: {
        'deepchat.nsh.test.locale': spec.locale,
        'deepchat.nsh.test.seedInterruptedInteractions': '1'
      }
    })

    await app.waitUntil(() => app.shows('id:chat-interaction-dock-interrupted'))
    await app.waitUntil(() => app.shows('id:inline-question-interrupted-q-restarted'))
    await app.waitUntil(() => app.shows('id:inline-permission-interrupted-perm-int-1'))

    const visible = app.texts()
    // Localized interrupted badge + reason messages shown cleanly
    expect(visible.some((line) => line === spec.interrupted)).toBe(true)
    expect(visible.some((line) => line.includes(spec.questionReason))).toBe(true)
    expect(visible.some((line) => line.includes(spec.permissionReason))).toBe(true)
    expect(visible.some((line) => line.includes(spec.genericReason))).toBe(true)

    // NEVER leak raw snake_case reason codes into visible UI text
    expect(visible.some((line) => line.includes('app_restarted_while_waiting_for_answer'))).toBe(
      false
    )
    expect(visible.some((line) => line.includes('permission_interrupted'))).toBe(false)
    expect(visible.some((line) => line.includes('unexpected_internal_code'))).toBe(false)

    // Interrupted permission never shows Permission denied; fallback error is suppressed
    expect(visible.some((line) => line.includes(spec.permissionDenied))).toBe(false)
    expect(app.shows('id:message-error-fallback-t21-a-1')).toBe(false)

    // Interrupted question shows ONE Retry action while dock owns it (deduplicated)
    // and non-recoverable interrupted question hides Retry
    expect(app.shows('id:native-question-retry-q-restarted')).toBe(true)
    expect(app.shows('id:inline-question-retry-q-restarted')).toBe(false)
    expect(app.shows('id:inline-question-retry-q-unknown')).toBe(false)

    // Explicitly answered and explicitly denied questions remain accurate
    expect(app.shows('id:inline-question-resolved-q-answered')).toBe(true)
    expect(visible.some((line) => line.includes('Plum'))).toBe(true)
    expect(app.shows('id:inline-question-resolved-q-denied')).toBe(true)
    expect(visible.some((line) => line.includes(spec.questionRejected))).toBe(true)

    // Dismissing the bottom dock exposes the inline Retry button on the interrupted card cleanly
    await app.press('id:chat-interaction-dock-interrupted-dismiss-btn')
    await app.waitUntil(() => !app.shows('id:chat-interaction-dock-interrupted'))
    await app.waitUntil(() => app.shows('id:inline-question-retry-q-restarted'))
  }
})

test('renders unconfirmed ACP tool calls distinctly and shows truncation footer with Continue action (A25 / A26)', async () => {
  for (const spec of [
    {
      locale: 'en-US',
      unconfirmed: 'Unconfirmed',
      completed: 'Done',
      maxTokens: 'Output limit reached.',
      maxTurnRequests: 'Turn request limit reached.',
      continueLabel: 'Continue',
      continueMessage: 'Continue from where you left off.'
    },
    {
      locale: 'zh-CN',
      unconfirmed: '结果未确认',
      completed: '完成',
      maxTokens: '已达到输出长度上限。',
      maxTurnRequests: '已达到单轮请求上限。',
      continueLabel: '继续',
      continueMessage: '请从刚才停下的地方继续。'
    }
  ] as const) {
    await using app = await open('./src/TestApp.tsx', {
      platform: 'macos',
      width: 1200,
      height: 820,
      locale: spec.locale,
      storage: {
        'deepchat.nsh.test.locale': spec.locale,
        'deepchat.nsh.test.seedAcpToolAndTruncation': '1'
      }
    })

    await app.waitUntil(() => app.shows('id:tool-call-unconfirmed-tc-unconfirmed-1'))
    await app.waitUntil(() => app.shows('id:output-truncated-action-act-trunc-tokens'))
    await app.waitUntil(() => app.shows('id:output-truncated-action-act-trunc-turns'))

    // A25: unconfirmed tool call shows localized Unconfirmed label and NEVER "Completed"
    expect(app.shows(`id:tool-call-trigger-tc-unconfirmed-1 >> text:${spec.unconfirmed}`)).toBe(
      true
    )
    expect(app.shows(`id:tool-call-trigger-tc-unconfirmed-1 >> text:${spec.completed}`)).toBe(false)
    // Confirmed tool call on normal message still shows finished
    expect(app.shows(`id:tool-call-trigger-tc-confirmed >> text:${spec.completed}`)).toBe(true)

    // A26: normal end_turn message shows zero truncation notice
    expect(
      app.shows('id:message-assistant-acp-a-normal >> id:output-truncated-action-acp-a-normal-meta')
    ).toBe(false)

    // Both max_tokens and max_turn_requests show localized notice + Continue button
    expect(app.shows(`id:output-truncated-action-act-trunc-tokens >> text:${spec.maxTokens}`)).toBe(
      true
    )
    expect(
      app.shows(`id:output-truncated-action-act-trunc-turns >> text:${spec.maxTurnRequests}`)
    ).toBe(true)
    expect(app.shows('id:output-truncated-continue-act-trunc-tokens')).toBe(false)
    expect(app.shows('id:output-truncated-continue-act-trunc-turns')).toBe(true)

    // Clicking Continue sends the localized continuation prompt cleanly
    await app.press('id:output-truncated-continue-act-trunc-turns')
    await app.waitUntil(() => app.texts().some((line) => line.includes(spec.continueMessage)))
    await app.waitUntil(() => !app.shows('id:output-truncated-continue-act-trunc-turns'))
  }
})

test('opens new-thread-agent-selector reliably across 6+ Escape cycles and selects ACP agent without duplicate sessions (U08)', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 800,
    storage: {
      'deepchat.nsh.test.seedAcpAgent': '1'
    }
  })

  await app.waitUntil(() => app.shows('id:new-thread-agent-selector'))

  // 6 consecutive open -> verify enabled ACP candidate -> Escape -> closed cycles
  for (let cycle = 1; cycle <= 6; cycle += 1) {
    await app.press('id:new-thread-agent-selector')
    try {
      await app.waitUntil(
        () =>
          app.shows('id:new-thread-agent-menu') && app.shows('id:new-thread-agent-option-qa-agent')
      )
    } catch (err) {
      throw new Error(
        `[U08 cycle ${cycle}] agent selector did not display QA Agent ` +
          `(menu=${app.shows('id:new-thread-agent-menu')}): ${err instanceof Error ? err.message : String(err)}`
      )
    }
    expect(app.texts().some((line) => line === 'DeepChat')).toBe(true)
    expect(app.texts().some((line) => line === 'QA Agent')).toBe(true)

    await app.keyboard.press('Escape')
    await app.waitUntil(() => !app.shows('id:new-thread-agent-menu'))
  }

  // Selecting QA Agent updates the selector without creating duplicate sessions
  await app.press('id:new-thread-agent-selector')
  await app.waitUntil(() => app.shows('id:new-thread-agent-option-qa-agent'))
  await app.press('id:new-thread-agent-option-qa-agent')
  await app.waitUntil(() => !app.shows('id:new-thread-agent-menu'))
  await app.waitUntil(() => app.shows('id:new-thread-agent-selector >> text:QA Agent'))
  expect(app.shows('id:new-thread-view')).toBe(true)
})

test('highlights the selected option on open and preserves inside/outside icon parity across menus and selects', async () => {
  await using app = await open('./src/TestApp.tsx', {
    platform: 'macos',
    width: 1200,
    height: 800,
    storage: {
      'deepchat.nsh.test.seedAcpAgent': '1'
    }
  })

  // 1. Composer permission dropdown: select Full access (index 2), reopen, verify highlight & icon parity
  await app.press('id:composer-permission-btn')
  await app.waitUntil(() => app.shows('id:composer-permission-popover'))
  await app.press('id:permission-option-full_access')
  await app.waitUntil(() => !app.shows('id:composer-permission-popover'))
  expect(app.shows('id:composer-permission-icon-shield-alert')).toBe(true)

  await app.press('id:composer-permission-btn')
  await app.waitUntil(() => app.shows('id:composer-permission-popover'))

  // Selected item (full_access) is highlighted; item 0 (default) & item 1 (auto_approve) are NOT
  expect(app.accessibility('id:permission-option-full_access')?.selected).toBe(true)
  expect(app.accessibility('id:permission-option-default')?.selected).toBe(false)
  expect(app.viewStyle('id:permission-option-full_access')?.backgroundColor).toBeTruthy()
  expect(app.viewStyle('id:permission-option-default')?.backgroundColor).toBeFalsy()
  expect(app.viewStyle('id:permission-option-auto_approve')?.backgroundColor).toBeFalsy()

  // Inside menu preserves each option's own icon alongside the right-side check
  expect(app.shows('id:permission-option-default-icon-shield')).toBe(true)
  expect(app.shows('id:permission-option-auto_approve-icon-shield-check')).toBe(true)
  expect(app.shows('id:permission-option-full_access-icon-shield-alert')).toBe(true)
  expect(app.shows('id:permission-option-full_access-selected-check')).toBe(true)
  expect(app.shows('id:permission-option-default-selected-check')).toBe(false)

  // Hover moves the active highlight cleanly while keeping the selected checkmark
  await app.hover('id:permission-option-default')
  await app.waitUntil(() => Boolean(app.viewStyle('id:permission-option-default')?.backgroundColor))
  expect(app.viewStyle('id:permission-option-full_access')?.backgroundColor).toBeFalsy()
  expect(app.shows('id:permission-option-full_access-selected-check')).toBe(true)
  await app.keyboard.press('Escape')
  await app.waitUntil(() => !app.shows('id:composer-permission-popover'))

  // 2. Sibling composer thinking effort picker: switch to reasoning model, select non-first item
  await app.press('id:composer-model-select')
  await app.waitUntil(() => app.shows('id:composer-model-popover'))
  await app.press('id:model-option-anthropic-claude-sonnet-4-5')
  await app.waitUntil(() => !app.shows('id:composer-model-popover'))
  await app.waitUntil(() => app.shows('id:composer-thinking-btn'))

  await app.press('id:composer-thinking-btn')
  await app.waitUntil(() => app.shows('id:composer-thinking-popover'))
  await app.press('id:thinking-option-high')
  await app.waitUntil(() => !app.shows('id:composer-thinking-popover'))

  await app.press('id:composer-thinking-btn')
  await app.waitUntil(() => app.shows('id:composer-thinking-popover'))
  expect(app.accessibility('id:thinking-option-high')?.selected).toBe(true)
  expect(app.accessibility('id:thinking-option-low')?.selected).toBe(false)
  expect(app.viewStyle('id:thinking-option-high')?.backgroundColor).toBeTruthy()
  expect(app.viewStyle('id:thinking-option-low')?.backgroundColor).toBeFalsy()
  await app.keyboard.press('Escape')
  await app.waitUntil(() => !app.shows('id:composer-thinking-popover'))

  // 3. New thread agent dropdown: selecting non-first ACP agent matches trigger icon and highlight
  await app.press('id:new-thread-agent-selector')
  await app.waitUntil(() => app.shows('id:new-thread-agent-option-qa-agent'))
  expect(app.shows('id:new-thread-agent-option-deepchat-image')).toBe(true)
  expect(app.shows('id:new-thread-agent-option-qa-agent-icon-bot')).toBe(true)
  await app.press('id:new-thread-agent-option-qa-agent')
  await app.waitUntil(() => !app.shows('id:new-thread-agent-menu'))
  expect(app.shows('id:new-thread-agent-icon-bot')).toBe(true)

  await app.press('id:new-thread-agent-selector')
  await app.waitUntil(() => app.shows('id:new-thread-agent-menu'))
  expect(app.accessibility('id:new-thread-agent-option-qa-agent')?.selected).toBe(true)
  expect(app.accessibility('id:new-thread-agent-option-deepchat')?.selected).toBe(false)
  expect(app.viewStyle('id:new-thread-agent-option-qa-agent')?.backgroundColor).toBeTruthy()
  expect(app.viewStyle('id:new-thread-agent-option-deepchat')?.backgroundColor).toBeFalsy()
  expect(app.shows('id:new-thread-agent-option-qa-agent-icon-bot')).toBe(true)
  expect(app.shows('id:new-thread-agent-option-qa-agent-selected-check')).toBe(true)
  await app.keyboard.press('Escape')
  await app.waitUntil(() => !app.shows('id:new-thread-agent-menu'))

  // 4. Shared Select primitive: selected non-first option is highlighted on open
  await app.press('id:sidebar-settings-btn')
  await app.waitUntil(() => app.windowIds().includes('settings'))
  await app.waitUntil(() => app.shows('id:settings-nav-common'))
  await app.press('id:settings-nav-common')
  await app.waitUntil(() => app.shows('id:settings-theme-select'))
  await app.press('id:settings-theme-select')
  await app.waitUntil(() => app.shows('id:settings-theme-select-option-dark'))
  await app.press('id:settings-theme-select-option-dark')
  await app.waitUntil(() => !app.shows('id:settings-theme-select-popup'))

  await app.press('id:settings-theme-select')
  await app.waitUntil(() => app.shows('id:settings-theme-select-popup'))
  expect(app.accessibility('id:settings-theme-select-option-dark')?.selected).toBe(true)
  expect(app.accessibility('id:settings-theme-select-option-system')?.selected).toBe(false)
  expect(app.viewStyle('id:settings-theme-select-option-dark')?.backgroundColor).toBeTruthy()
  expect(app.viewStyle('id:settings-theme-select-option-system')?.backgroundColor).toBeFalsy()
  await app.keyboard.press('Escape')
})

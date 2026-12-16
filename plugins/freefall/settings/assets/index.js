const node = (id) => document.getElementById(id)
const testButton = node('test-runtime')
const retryButton = node('retry-runtime')

function setMessage(message = '', kind = 'info', detail = '') {
  node('message').textContent = message
  node('message').className = `message message-${kind}`
  node('message-detail').hidden = !detail || detail === message
  node('message-detail-text').textContent = detail
}

function setStatus(id, text, state = 'muted') {
  const element = node(id)
  element.textContent = text
  element.className = `permission-pill permission-${state}`
}

async function refreshStatus() {
  const status = await window.deepchatPlugin.getStatus()
  const runtime = status.runtime
  const server = status.mcpServers?.find((entry) => entry.serverId === 'freefall')
  const unavailable = !runtime || runtime.state === 'missing' || runtime.state === 'error'
  const quarantined = server?.lifecycleState === 'quarantined'
  const blocked = status.activationError || server?.integrityError
  const canTest = status.enabled && server && !status.activationError && !unavailable

  node('check').disabled = !status.enabled
  node('guide').disabled = !status.enabled
  node('enable-first').hidden = status.enabled
  node('plugin-state').textContent = status.enabled ? 'Enabled' : 'Disabled'
  node('plugin-state').className = `state state-${status.enabled ? 'ok' : 'muted'}`
  const runtimeState = runtime?.state || 'unknown'
  setStatus('runtime-state', runtimeState, unavailable ? 'denied' : 'ok')
  node('runtime-version').textContent = runtime?.version || 'Unknown'
  node('runtime-platform').textContent = `${status.platform}/${status.arch}`
  node('runtime-command').textContent = runtime?.command || 'Unknown'
  node('runtime-helper-app').textContent = runtime?.helperAppPath || 'Unknown'
  testButton.hidden = !canTest || (quarantined && !blocked)
  retryButton.hidden = !canTest || !quarantined || Boolean(blocked)

  if (blocked) {
    setStatus('mcp-state', 'Error', 'denied')
    setMessage('Freefall could not validate its runtime. Reinstall DeepChat.', 'error', blocked)
  } else if (unavailable || !server) {
    setStatus('mcp-state', 'Unavailable', 'denied')
    if (unavailable) {
      setMessage('Freefall is unavailable. Reinstall DeepChat.', 'error', runtime?.lastError)
    } else {
      setMessage()
    }
  } else if (quarantined) {
    setStatus('mcp-state', 'Quarantined', 'denied')
    setMessage(
      'Freefall stopped after an unclean exit. Retry when the desktop is safe to control.',
      'warning',
      server.lastError
    )
  } else if (server.lastError) {
    setStatus('mcp-state', 'Error', 'denied')
    setMessage('Freefall could not start.', 'error', server.lastError)
  } else {
    const state = server.running ? 'Running' : server.enabled ? 'Ready on demand' : 'Disabled'
    setStatus('mcp-state', state, server.running || server.enabled ? 'ok' : 'muted')
    setMessage()
  }
}

async function invoke(action) {
  const result = await window.deepchatPlugin.invokeAction(action)
  if (!result.ok) throw new Error(result.error || 'Freefall operation failed.')
  return result.data
}

function setPermission(id, value) {
  if (value === 'granted' || value === true) {
    setStatus(id, 'Granted', 'ok')
    return false
  }
  if (value === 'missing' || value === 'denied' || value === false) {
    setStatus(id, 'Denied', 'denied')
    return true
  }
  setStatus(id, 'Unknown')
  return false
}

async function checkPermissions() {
  setMessage('Checking permissions...')
  const data = await invoke('runtime.checkPermissions')
  if (!data) throw new Error('Freefall returned no permission status.')
  const missing = [
    setPermission('accessibility', data.accessibility),
    setPermission('screen-recording', data.screenRecording),
    setPermission('input-monitoring', data.diagnostics?.input_monitoring)
  ].includes(true)
  if (data.error) {
    setMessage('Freefall could not check permissions.', 'error', data.error)
  } else if (missing) {
    setMessage('Grant the missing permissions, then check again.', 'warning')
  } else {
    setMessage()
  }
}

async function runRuntimeAction(action, progress, success) {
  testButton.disabled = true
  retryButton.disabled = true
  setMessage(progress)
  try {
    await invoke(action)
  } finally {
    try {
      await refreshStatus()
    } finally {
      testButton.disabled = false
      retryButton.disabled = false
    }
  }
  setMessage(success)
}

function onClick(id, action) {
  node(id).addEventListener('click', async (event) => {
    event.preventDefault()
    try {
      await action()
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error), 'error')
    }
  })
}

onClick('check', checkPermissions)
onClick('guide', async () => {
  await invoke('runtime.openPermissionGuide')
  setMessage('System Settings opened.')
})
onClick('project-link', () => invoke('runtime.openProject'))
onClick('disable', async () => {
  const result = await window.deepchatPlugin.disable()
  if (!result.ok) throw new Error(result.error || 'Freefall could not be disabled.')
  await refreshStatus()
})
onClick('test-runtime', () =>
  runRuntimeAction('runtime.test', 'Testing Freefall...', 'Runtime test completed successfully.')
)
onClick('retry-runtime', () =>
  runRuntimeAction('runtime.retry', 'Retrying Freefall...', 'Runtime retry completed.')
)

function loadStatus() {
  node('check').disabled = true
  node('guide').disabled = true
  refreshStatus().catch((error) =>
    setMessage(error instanceof Error ? error.message : String(error), 'error')
  )
}

window.addEventListener('focus', loadStatus)
loadStatus()

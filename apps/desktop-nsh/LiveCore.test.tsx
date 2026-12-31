import { expect, test } from 'nsh/test'
import { CoreBridge } from 'deepchat-native'
import { DEEPCHAT_ROUTE_CATALOG } from '../../src/shared/contracts/routes'
import { bootstrapNshCore, createNshDeepchatBridge, shutdownNshCore } from './src/api/bridge'
import { selectedProjectPath } from './src/stores/projectStore'
import {
  composerDraftsByKey,
  flushPersistedNewThreadDrafts,
  getComposerDraft,
  hydrateComposerDrafts,
  updateComposerDraft
} from './src/stores/sessionStore'

const SKIP_AUTO_ROUTES = new Set([
  'device.restartApp',
  'device.resetDataByType',
  'device.selectDirectory',
  'device.selectFiles',
  'project.selectDirectory',
  'project.openDirectory',
  'window.closeCurrent',
  'window.minimizeCurrent',
  'window.toggleMaximizeCurrent',
  'window.closeSettings',
  'window.closeFloatingCurrent',
  'window.focusMain',
  'window.previewFile',
  'config.openLoggingFolder',
  'skills.openFolder',
  'skills.previewSyncDirectoryImport',
  'sync.openFolder',
  'sync.startBackup',
  'sync.uploadToCloud',
  'sync.pullFromCloud',
  'sync.testCloud',
  'syncHost.start',
  'syncHost.stop',
  'syncHost.startTunnel',
  'syncHost.stopTunnel',
  'syncPeer.pull',
  'syncPeer.syncNow',
  'oauth.chatgpt.startLogin',
  'oauth.chatgpt.reopenBrowser',
  'oauth.chatgpt.logout',
  'oauth.tokenDance.connect',
  'oauth.traceEngine.beginConnect',
  'oauth.xaiGrok.startDeviceLogin',
  'oauth.xaiGrok.logout',
  'oauth.githubCopilot.startLogin',
  'oauth.githubCopilot.startDeviceFlowLogin',
  'remoteControl.startFeishuAuth',
  'remoteControl.waitForFeishuAuth',
  'remoteControl.startFeishuInstall',
  'remoteControl.waitForFeishuInstall',
  'remoteControl.startWeixinIlinkLogin',
  'remoteControl.waitForWeixinIlinkLogin',
  'upgrade.check',
  'upgrade.startDownload',
  'upgrade.restartToUpdate',
  'upgrade.openUpdate',
  'browser.loadUrl',
  'browser.attachCurrentWindow',
  'browser.destroy',
  'browser.clearSandboxData',
  'providers.catalog.refresh',
  'providers.catalog.ensureFresh',
  'providers.refreshModels',
  'providers.listOllamaModels',
  'providers.listOllamaRunningModels',
  'config.refreshProviderDb',
  'config.refreshAcpRegistry',
  'mcp.refreshNpmRegistry',
  'mcp.router.listMarketServers',
  'nowledgeMem.testConnection',
  'debug.createMockSession',
  'debug.triggerError',
  'toolchains.install',
  'toolchains.repair',
  'toolchains.pickCustom',
  'cronJobs.restartScheduler',
  'sessions.clearMessages',
  'memory.clear',
  'memory.reindex',
  'ocr.clearCache'
])

test('boots live Rust DeepChatCore with full contract parity, core workflows, and security boundaries', async () => {
  const runId = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`
  const userDataDir = `/tmp/deepchat-live-core-test-${runId}`

  await bootstrapNshCore({ userDataPath: userDataDir })
  const bridge = createNshDeepchatBridge()

  try {
    // 1. Sweep all safe empty-input routes through real Rust Core invocation
    let autoPass = 0
    const autoFailures: Array<{ route: string; error: string }> = []
    for (const [routeName, contract] of Object.entries(DEEPCHAT_ROUTE_CATALOG)) {
      if (SKIP_AUTO_ROUTES.has(routeName)) continue
      if (!contract.acceptsEmptyInput) continue
      try {
        await bridge.invoke(routeName as never, {} as never)
        autoPass++
      } catch (err) {
        autoFailures.push({ route: routeName, error: String(err) })
      }
    }
    expect(autoFailures).toEqual([])
    expect(autoPass).toBeGreaterThanOrEqual(120)

    // 2. Providers, capabilities, and credential hygiene (S01)
    const provs = await bridge.invoke('providers.list', {})
    expect(provs.providers.length).toBeGreaterThanOrEqual(20)
    for (const id of ['llmhub', 'nodecode', 'trace-engine', 'aiapi-network', 'tokendance']) {
      const provider = provs.providers.find((item) => item.id === id)
      expect(provider?.enable).toBe(false)
      expect(provider?.apiKey).toBe('')
    }
    const trace = await bridge.invoke('oauth.traceEngine.finishConnect', {
      providerId: 'trace-engine'
    })
    expect(trace.success).toBe(false)
    const caps = await bridge.invoke('models.getCapabilities', {
      providerId: 'openai',
      modelId: 'gpt-4o'
    })
    expect(caps.capabilities.mediaSettings.image).toBe(false)
    expect(caps.capabilities.mediaSettings.video).toBe(false)

    await bridge.invoke('providers.setCredential', {
      providerId: 'openai',
      action: 'set',
      kind: 'api-key',
      value: 'sk-live-core-secret-do-not-leak'
    })
    const pub = await bridge.invoke('providers.listPublic', {})
    expect(JSON.stringify(pub)).not.toContain('sk-live-core-secret-do-not-leak')
    await bridge.invoke('providers.setCredential', {
      providerId: 'openai',
      action: 'clear',
      kind: 'api-key'
    })

    // 3. Workspace ensure + register + readDirectory + preview + search + git status
    const defaultWs = await bridge.invoke('project.ensureChatWorkspace', {})
    const wsPath = defaultWs.path
    expect(wsPath.length).toBeGreaterThan(0)
    await bridge.invoke('workspace.register', { workspacePath: wsPath })
    await bridge.invoke('workspace.readDirectory', { path: wsPath })
    await bridge.invoke('workspace.getGitStatus', { workspacePath: wsPath })
    await bridge.invoke('workspace.searchFiles', { workspacePath: wsPath, query: '' })
    const existsRes = await bridge.invoke('project.pathExists', { path: wsPath })
    expect(existsRes.exists).toBe(true)

    // Exercise the knowledge contracts against the isolated live core without a remote provider.
    const kb = { knowledgeBaseId: 'live-kb' }
    await bridge.invoke('workspace.register', { workspacePath: userDataDir })
    const filePath = `${userDataDir}/knowledge.txt`
    await bridge.invoke('workspace.writeFile', {
      path: filePath,
      content: 'DeepChat index fixture'
    })
    await bridge.invoke('knowledge.pauseAllRunningTasks', kb)
    const added = await bridge.invoke('knowledge.addFile', { ...kb, filePath })
    expect(added.result.data?.status).toBe('paused')
    await bridge.invoke('knowledge.resumeAllPausedTasks', kb)
    const search = { ...kb, query: 'DeepChat index fixture' }
    const indexed = await bridge.invoke('knowledge.similarityQuery', search)
    expect(indexed.results[0]?.metadata.content).toBe(search.query)
    await bridge.invoke('knowledge.deleteFile', { ...kb, fileId: added.result.data!.id })
    expect((await bridge.invoke('knowledge.similarityQuery', search)).results).toEqual([])

    const configs = [
      {
        id: kb.knowledgeBaseId,
        description: 'Live KB',
        enabled: true,
        embedding: { providerId: 'missing-provider', modelId: 'fixture' },
        dimensions: 128,
        normalized: true,
        fragmentsNumber: 2
      }
    ]
    await bridge.invoke('config.setKnowledgeConfigs', { configs, expectedConfigs: [] })
    const failedImport = await bridge.invoke('knowledge.addFile', { ...kb, filePath })
    expect(failedImport.result.data?.status).toBe('error')
    await bridge.invoke('config.setKnowledgeConfigs', {
      configs: [],
      expectedConfigs: configs,
      removeId: kb.knowledgeBaseId
    })
    expect((await bridge.invoke('knowledge.listFiles', kb)).files).toEqual([])

    // 4. Sessions CRUD + draft + generationSettings + tapeInspector + fork + export + search
    selectedProjectPath.set(wsPath)
    updateComposerDraft(null, () => ({
      text: 'Use the attached file',
      attachments: [],
      inlineItems: [
        { type: 'skill', offset: 0, skillName: 'notes' },
        { type: 'file-reference', offset: 0, filePath, relativePath: 'test.txt' }
      ]
    }))
    await flushPersistedNewThreadDrafts()
    composerDraftsByKey.set({})
    await hydrateComposerDrafts()
    expect(getComposerDraft(null).inlineItems.length).toBe(2)
    selectedProjectPath.set(null)
    updateComposerDraft(null, (prev) => ({ ...prev, text: prev.text + '.' }))
    expect(getComposerDraft(null).text).toBe('Use the attached file.')
    expect(getComposerDraft(null).inlineItems.map((i) => i.type)).toEqual(['file-reference'])
    await flushPersistedNewThreadDrafts()

    const draft = await bridge.invoke('sessions.createDraft', {
      agentId: 'deepchat',
      projectDir: wsPath
    })
    await bridge.invoke('sessions.discardDraft', { sessionId: draft.sessionId })

    const created = await bridge.invoke('sessions.create', {
      agentId: 'deepchat',
      message: 'Initial parity check message',
      projectDir: wsPath,
      providerId: 'openai',
      modelId: 'gpt-4o'
    })
    const sessionId = created.session.id
    const renamed = await bridge.invoke('sessions.rename', {
      sessionId,
      title: 'Live Core Parity Session'
    })
    expect(renamed.session.title).toBe('Live Core Parity Session')
    const pinned = await bridge.invoke('sessions.togglePinned', { sessionId, pinned: true })
    expect(pinned.session.isPinned).toBe(true)

    await bridge.invoke('sessions.setPermissionMode', { sessionId, mode: 'full_access' })
    await bridge.invoke('sessions.updateGenerationSettings', {
      sessionId,
      settings: { temperature: 0, maxTokens: 2048 }
    })
    const gs = await bridge.invoke('sessions.getGenerationSettings', { sessionId })
    expect(gs.settings?.temperature).toBe(0)

    const restored = await bridge.invoke('sessions.restore', { sessionId })
    expect(restored.session?.id).toBe(sessionId)
    await bridge.invoke('sessions.listMessagesPage', { sessionId, limit: 20 })
    await bridge.invoke('sessions.getContextOccupancy', { sessionId })
    await bridge.invoke('sessions.getCompactionSnapshot', { sessionId })
    await bridge.invoke('sessions.listTapeInspectorPage', { sessionId, mode: 'tail' })
    await bridge.invoke('sessions.listMessageTraces', { messageId: 'msg-none' })
    await bridge.invoke('sessions.listPendingInputs', { sessionId })
    await bridge.invoke('sessions.getDisabledAgentTools', { sessionId })
    await bridge.invoke('sessions.export', { sessionId, format: 'markdown' })

    const firstMsgId = restored.messages[0]?.id
    if (firstMsgId) {
      const forked = await bridge.invoke('sessions.fork', {
        sourceSessionId: sessionId,
        targetMessageId: firstMsgId,
        newTitle: 'Forked Live Core Session'
      })
      await bridge.invoke('sessions.delete', { sessionId: forked.session.id })
    }

    const hist = await bridge.invoke('sessions.searchHistory', { query: 'Parity' })
    expect(hist.hits.length).toBeGreaterThan(0)

    // 5. MCP, Skills, SkillSync, Plugins, Memory, Cron, Remote, Browser, CLI, Toolchains, DB Security
    const mcpServers = await bridge.invoke('mcp.getServers', {})
    expect(Object.keys(mcpServers.servers).length).toBeGreaterThan(0)
    await bridge.invoke('mcp.listPublic', {})
    await bridge.invoke('mcp.listToolDefinitions', {})
    await bridge.invoke('mcp.apps.prepareHtmlRender', {
      conversationId: sessionId,
      messageId: 'm1',
      blockId: 'b1'
    })

    const skillDir = await bridge.invoke('skills.getDirectory', { agentId: 'deepchat' })
    expect(skillDir.path.length).toBeGreaterThan(0)
    await bridge.invoke('skills.getActive', { conversationId: sessionId })
    await bridge.invoke('skillSync.scanExternalTools', {})
    await bridge.invoke('plugins.list', {})
    const cuMode = await bridge.invoke('computerUse.setPreviewMode', {
      sessionId,
      mode: 'eligible'
    })
    expect(cuMode.surface).toBe('none')

    const memAdded = await bridge.invoke('memory.add', {
      agentId: 'deepchat',
      content: 'LiveCore secret memory verification payload',
      kind: 'semantic'
    })
    const memHealth = await bridge.invoke('memory.getHealth', { agentId: 'deepchat' })
    expect(JSON.stringify(memHealth)).not.toContain('LiveCore secret memory')
    await bridge.invoke('memory.page', { agentId: 'deepchat', limit: 10 })
    await bridge.invoke('memory.listAuditEvents', { agentId: 'deepchat' })
    await bridge.invoke('memory.listDirectives', { agentId: 'deepchat' })
    if (memAdded.result.memoryId) {
      await bridge.invoke('memory.delete', {
        agentId: 'deepchat',
        memoryId: memAdded.result.memoryId
      })
    }

    await bridge.invoke('cronJobs.validateSchedule', {
      cronExpr: '*/5 * * * *',
      timezone: 'Asia/Shanghai'
    })
    await bridge.invoke('cronJobs.previewSchedule', {
      cronExpr: '0 9 * * *',
      timezone: 'Asia/Shanghai',
      count: 3
    })
    const job = await bridge.invoke('cronJobs.upsert', {
      agentId: 'deepchat',
      name: 'LiveCore Job',
      enabled: false,
      cronExpr: '0 9 * * *',
      timezone: 'UTC',
      misfirePolicy: 'run_once',
      taskPrompt: 'Hello cron',
      delivery: {
        targets: [{ type: 'remote', remoteId: 'discord', channelId: 'discord:dm:7', mode: 'full' }],
        suppressSuccessNotification: false,
        notifyOnFailure: true
      }
    })
    expect(job.job.delivery.targets[0].mode).toBe('full')
    const disabledRun = await bridge.invoke('cronJobs.runNow', { id: job.job.id }).then(
      () => 'started',
      () => 'rejected'
    )
    expect(disabledRun).toBe('rejected')
    expect((await bridge.invoke('cronJobs.listRuns', { jobId: job.job.id })).runs).toEqual([])
    await bridge.invoke('cronJobs.toggle', { id: job.job.id, enabled: true })
    const manual = await bridge.invoke('cronJobs.runNow', { id: job.job.id })
    const receipts = await bridge.invoke('cronJobs.listDeliveries', { runId: manual.run.id })
    expect(receipts.deliveries.some((r) => r.status === 'success')).toBe(false)
    await bridge.invoke('cronJobs.listRuns', { jobId: job.job.id })
    await bridge.invoke('cronJobs.delete', { id: job.job.id })

    const remote = await bridge.invoke('remoteControl.listChannels', {})
    expect(
      remote.channels
        .filter((c) => c.supportsCronDelivery)
        .map((c) => c.id)
        .sort()
    ).toEqual(['discord', 'feishu', 'telegram', 'weixin-ilink'])
    await bridge.invoke('remoteControl.getChannelStatus', { channel: 'telegram' })
    await bridge.invoke('remoteControl.getChannelSettings', { channel: 'telegram' })
    await bridge.invoke('remoteControl.getChannelPairingSnapshot', { channel: 'telegram' })

    await bridge.invoke('browser.getStatus', { sessionId })
    await bridge.invoke('browser.import.scan', {})
    await bridge.invoke('cli.status', {})
    await bridge.invoke('cli.version', {})
    await bridge.invoke('cli.capabilities', {})
    await bridge.invoke('cli.doctor', {})
    await bridge.invoke('tools.listDefinitions', {})
    await bridge.invoke('toolchains.getStatus', {})
    await bridge.invoke('orchestration.getCapability', { sessionId })
    await bridge.invoke('orchestration.liveDelegation.list', {
      parentSessionId: sessionId,
      limit: 20
    })

    // CLI-surface tool.{search,describe,call} direct native checks
    const searchRaw = JSON.parse(
      await CoreBridge.invoke('tool.search', JSON.stringify({ query: 'read' }), 1)
    ) as { tools?: unknown[]; truncated?: boolean }
    expect(Array.isArray(searchRaw.tools)).toBe(true)
    expect(typeof searchRaw.truncated).toBe('boolean')
    const descRaw = JSON.parse(
      await CoreBridge.invoke('tool.describe', JSON.stringify({ target: 'read' }), 1)
    ) as { tool?: { name?: string; inputSchema?: unknown } }
    expect(typeof descRaw.tool?.name).toBe('string')
    expect(
      descRaw.tool?.inputSchema !== null && typeof descRaw.tool?.inputSchema === 'object'
    ).toBe(true)

    const repair = await bridge.invoke('databaseSecurity.repairSchema', {})
    expect(repair.report.status).toBe('healthy')
    expect(repair.report.remainingIssues).toEqual([])

    // 6. Security boundary enforcement (S01-S06)
    const expectRejected = async (fn: () => Promise<unknown>) => {
      let rejected = false
      try {
        await fn()
      } catch {
        rejected = true
      }
      expect(rejected).toBe(true)
    }

    await expectRejected(() =>
      bridge.invoke('providers.setCredential', {
        providerId: 'nonexistent-provider-xyz',
        action: 'set',
        kind: 'api-key',
        value: 'sk-test'
      })
    )
    await expectRejected(() => bridge.invoke('file.readFile', { path: '/etc/passwd' }))
    await expectRejected(() => bridge.invoke('file.readFile', { path: '../../../etc/passwd' }))
    await expectRejected(() => bridge.invoke('artifacts.read', { id: '/etc/passwd' }))
    await expectRejected(() => bridge.invoke('workspace.readDirectory', { path: '/etc' }))

    // S04: built-in read rejects files outside registered workspaces
    const callRaw = JSON.parse(
      await CoreBridge.invoke(
        'tool.call',
        JSON.stringify({ target: 'read', arguments: { path: '/etc/passwd' } }),
        1
      )
    ) as { step?: { status?: string } }
    expect(callRaw.step?.status).not.toBe('succeeded')

    // S06: persisted non-draft session refuses draftWorkdir override
    const noDirSess = await bridge.invoke('sessions.create', {
      agentId: 'deepchat',
      message: 'No workdir security check'
    })
    await expectRejected(() =>
      bridge.invoke('terminal.attach', {
        sessionId: noDirSess.session.id,
        draftWorkdir: '/tmp',
        cols: 80,
        rows: 24
      })
    )
    await bridge.invoke('sessions.delete', { sessionId: noDirSess.session.id })
    await bridge.invoke('sessions.delete', { sessionId })
  } finally {
    await shutdownNshCore()
  }
})

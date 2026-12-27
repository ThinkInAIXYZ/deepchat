import { mount, Storage } from 'nsh'
import { offlinePreviewMode } from './api'
import { registerNshFeatureSlots } from './bootstrapSlots'
import { seedOfflineWorkspaceDemo } from './features/sidepanel/workspace/useWorkspaceSync'
import { AppShell } from './shell/AppShell'
import { applyLocalePreference, thinkCollapsePreference } from './stores/app'
import { messagesBySession, streamingSessionIds } from './stores/chatStreamStore'
import { permissionMode, seedOfflinePreviewCatalog } from './stores/modelCatalogStore'
import { projectsLoaded } from './stores/projectStore'
import { activeSessionId, sessions, sessionsLoaded } from './stores/sessionStore'

offlinePreviewMode.set(true)
registerNshFeatureSlots()
seedOfflinePreviewCatalog()
seedOfflineWorkspaceDemo()
sessionsLoaded.set(true)
projectsLoaded.set(true)

void Storage.getItem('deepchat.nsh.test.seedPendingPermission').then((flag) => {
  if (flag !== '1') return
  const sid = 'test-perm-session-1'
  const now = Date.now()
  sessions.update((list) => [
    {
      id: sid,
      title: 'ls',
      agentId: 'deepchat',
      projectDir: null,
      providerId: 'openai',
      modelId: 'gpt-5',
      isPinned: false,
      updatedAt: now,
      status: 'generating',
      isGenerating: true
    },
    ...list.filter((item) => item.id !== sid)
  ])
  permissionMode.set('default')
  streamingSessionIds.update((map) => ({ ...map, [sid]: true }))
  messagesBySession.update((map) => ({
    ...map,
    [sid]: [
      {
        id: 'test-perm-user-1',
        sessionId: sid,
        role: 'user',
        orderSeq: 1,
        createdAt: now - 1000,
        blocks: [{ id: 'test-perm-u-blk', type: 'content', content: 'ls' }]
      },
      {
        id: 'test-perm-assistant-1',
        sessionId: sid,
        role: 'assistant',
        orderSeq: 2,
        createdAt: now,
        updatedAt: now,
        isStreaming: true,
        providerId: 'openai',
        modelId: 'gpt-5',
        modelName: 'GPT-5',
        blocks: [
          {
            id: 'req-1:call-ls-1',
            type: 'tool_call',
            content: '',
            status: 'streaming',
            timestamp: now,
            toolId: 'call-ls-1',
            toolName: 'exec',
            toolArgs: JSON.stringify({ command: 'ls' })
          },
          {
            id: 'appr-ls-1',
            type: 'approval',
            actionType: 'tool_call_permission',
            content: 'Command requires approval',
            status: 'pending',
            timestamp: now,
            toolId: 'appr-ls-1',
            toolName: 'exec',
            toolArgs: JSON.stringify({ command: 'ls' }),
            interaction: {
              actionType: 'tool_call_permission',
              needsUserAction: true,
              canRememberCommand: true,
              permissionRequestRaw: JSON.stringify({ name: 'exec', input: { command: 'ls' } })
            }
          }
        ]
      }
    ]
  }))
  activeSessionId.set(sid)
})

void Storage.getItem('deepchat.nsh.test.seedStreamingProgress').then((flag) => {
  if (flag !== '1') return
  const sid = 'test-stream-progress-1'
  const now = Date.now()
  thinkCollapsePreference.set(true)
  sessions.update((list) => [
    {
      id: sid,
      title: 'Streaming Progress',
      agentId: 'deepchat',
      projectDir: null,
      providerId: 'openai',
      modelId: 'gpt-5',
      isPinned: false,
      updatedAt: now,
      status: 'generating',
      isGenerating: true
    },
    ...list.filter((item) => item.id !== sid)
  ])
  streamingSessionIds.update((map) => ({ ...map, [sid]: true }))
  messagesBySession.update((map) => ({
    ...map,
    [sid]: [
      {
        id: 'test-sp-user-1',
        sessionId: sid,
        role: 'user',
        orderSeq: 1,
        createdAt: now - 6000,
        blocks: [{ id: 'test-sp-u1', type: 'content', content: 'Check status' }]
      },
      {
        id: 'test-sp-assistant-empty',
        sessionId: sid,
        role: 'assistant',
        orderSeq: 2,
        createdAt: now - 5000,
        updatedAt: now - 5000,
        isStreaming: true,
        providerId: 'openai',
        modelId: 'gpt-5',
        modelName: 'GPT-5',
        blocks: []
      },
      {
        id: 'test-sp-assistant-live',
        sessionId: sid,
        role: 'assistant',
        orderSeq: 3,
        createdAt: now - 4000,
        updatedAt: now,
        isStreaming: true,
        providerId: 'openai',
        modelId: 'gpt-5',
        modelName: 'GPT-5',
        blocks: [
          {
            id: 'think-live-1',
            type: 'reasoning',
            content: 'Checking workspace files and diff state...',
            status: 'streaming',
            timestamp: now - 3500
          },
          {
            id: 'retry-1',
            type: 'action',
            actionType: 'rate_limit',
            content: 'upstream 503',
            status: 'streaming',
            timestamp: now - 1000,
            retryInfo: {
              attempt: 2,
              maxAttempts: 4,
              retryAtMs: now + 4000,
              kind: 'transient',
              reason: 'upstream 503'
            }
          }
        ]
      }
    ]
  }))
  activeSessionId.set(sid)
})

void Storage.getItem('deepchat.nsh.test.locale').then((locale) => {
  if (locale) {
    applyLocalePreference(locale)
  }
})

export function TestApp() {
  return <AppShell autoStartCore={false} autoConnectDesktop={false} />
}

mount(() => <TestApp />)

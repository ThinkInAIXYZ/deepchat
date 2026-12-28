import { mount, Storage } from 'nsh'
import { offlinePreviewMode } from './api'
import { registerNshFeatureSlots } from './bootstrapSlots'
import { seedOfflineWorkspaceDemo } from './features/sidepanel/workspace/useWorkspaceSync'
import { AppShell } from './shell/AppShell'
import { applyLocalePreference, thinkCollapsePreference } from './stores/app'
import {
  mapPersistedMessageRecord,
  messagesBySession,
  streamingSessionIds
} from './stores/chatStreamStore'
import { permissionMode, seedOfflinePreviewCatalog } from './stores/modelCatalogStore'
import { agents, projectsLoaded } from './stores/projectStore'
import { activeSessionId, sessions, sessionsLoaded } from './stores/sessionStore'

offlinePreviewMode.set(true)
registerNshFeatureSlots()
seedOfflinePreviewCatalog()
seedOfflineWorkspaceDemo()
sessionsLoaded.set(true)
projectsLoaded.set(true)

void Storage.getItem('deepchat.nsh.test.seedPendingPermission').then((flag) => {
  if (flag !== '1' && flag !== 'acp') return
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
              canRememberCommand: flag === '1',
              acpOptions:
                flag === 'acp'
                  ? [
                      { optionId: 'persistent', kind: 'allow_always', name: 'Always allow' },
                      { optionId: 'once', kind: 'reject_once', name: 'Deny once' }
                    ]
                  : undefined,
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

void Storage.getItem('deepchat.nsh.test.seedInterruptedInteractions').then((flag) => {
  if (flag !== '1') return
  const sid = 'test-interrupted-session-1'
  const now = Date.now()
  sessions.update((list) => [
    {
      id: sid,
      title: 'Interrupted Recovery',
      agentId: 'deepchat',
      projectDir: null,
      providerId: 'openai',
      modelId: 'gpt-5',
      isPinned: false,
      updatedAt: now,
      status: 'error',
      isGenerating: false
    },
    ...list.filter((item) => item.id !== sid)
  ])
  messagesBySession.update((map) => ({
    ...map,
    [sid]: [
      mapPersistedMessageRecord(
        {
          id: 't21-u-1',
          role: 'user',
          status: 'sent',
          orderSeq: 1,
          createdAt: now - 3000,
          content: JSON.stringify({ text: 'Ask me Plum or Lime' })
        },
        sid
      ),
      mapPersistedMessageRecord(
        {
          id: 't21-a-1',
          role: 'assistant',
          status: 'error',
          orderSeq: 2,
          createdAt: now - 2000,
          updatedAt: now - 1000,
          content: JSON.stringify([
            {
              id: 't21-q-answered',
              type: 'action',
              action_type: 'question_request',
              status: 'success',
              content: 'Earlier choice',
              tool_call: { id: 'q-answered' },
              extra: {
                needsUserAction: false,
                questionHeader: 'Earlier choice',
                questionText: 'Pick one',
                answerText: 'Plum'
              }
            },
            {
              id: 't21-q-denied',
              type: 'action',
              action_type: 'question_request',
              status: 'rejected',
              content: 'User rejected choice',
              tool_call: { id: 'q-denied' },
              extra: {
                needsUserAction: false,
                questionHeader: 'Dismissed choice',
                questionText: 'Skip?'
              }
            },
            {
              id: 't21-perm-interrupted',
              type: 'action',
              action_type: 'tool_call_permission',
              status: 'error',
              content: 'Command requires approval',
              tool_call: { id: 'perm-int-1', name: 'exec' },
              extra: {
                needsUserAction: false,
                interrupted: true,
                recoverable: true,
                interruptedReason: 'permission_interrupted'
              }
            },
            {
              id: 't21-q-unknown-reason',
              type: 'action',
              action_type: 'question_request',
              status: 'interrupted',
              content: 'Unknown reason question',
              tool_call: { id: 'q-unknown' },
              extra: {
                needsUserAction: false,
                interrupted: true,
                recoverable: false,
                interruptedReason: 'unexpected_internal_code'
              }
            },
            {
              id: 't21-q-interrupted',
              type: 'action',
              action_type: 'question_request',
              status: 'error',
              content: 'Plum or Lime?',
              tool_call: { id: 'q-restarted' },
              extra: {
                needsUserAction: false,
                interrupted: true,
                recoverable: true,
                questionResolution: 'interrupted',
                interruptedReason: 'app_restarted_while_waiting_for_answer',
                questionHeader: 'Choose fruit',
                questionText: 'Plum or Lime?',
                questionOptions: [{ label: 'Plum' }, { label: 'Lime' }]
              }
            }
          ])
        },
        sid,
        { providerId: 'openai', modelId: 'gpt-5', agentId: 'deepchat' }
      )
    ]
  }))
  activeSessionId.set(sid)
})

void Storage.getItem('deepchat.nsh.test.seedAcpToolAndTruncation').then((flag) => {
  if (flag !== '1') return
  const sid = 'test-acp-a25-a26-session-1'
  const now = Date.now()
  sessions.update((list) => [
    {
      id: sid,
      title: 'ACP Tool & Truncation',
      agentId: 'deepchat',
      projectDir: null,
      providerId: 'openai',
      modelId: 'gpt-5',
      isPinned: false,
      updatedAt: now,
      status: 'idle',
      isGenerating: false
    },
    ...list.filter((item) => item.id !== sid)
  ])
  messagesBySession.update((map) => ({
    ...map,
    [sid]: [
      mapPersistedMessageRecord(
        {
          id: 'acp-u-1',
          role: 'user',
          status: 'sent',
          orderSeq: 1,
          createdAt: now - 5000,
          content: JSON.stringify({ text: 'Normal reply' })
        },
        sid
      ),
      mapPersistedMessageRecord(
        {
          id: 'acp-a-normal',
          role: 'assistant',
          status: 'sent',
          orderSeq: 2,
          createdAt: now - 4000,
          updatedAt: now - 4000,
          content: JSON.stringify([
            {
              id: 'tc-confirmed',
              type: 'tool_call',
              status: 'success',
              content: '',
              tool_call: { id: 'tc-ok', name: 'read_ok', params: '{"path":"ok.txt"}' }
            },
            {
              id: 'blk-normal-text',
              type: 'content',
              status: 'success',
              content: 'Complete normal answer.'
            }
          ])
        },
        sid,
        { providerId: 'openai', modelId: 'gpt-5', agentId: 'deepchat' }
      ),
      mapPersistedMessageRecord(
        {
          id: 'acp-u-2',
          role: 'user',
          status: 'sent',
          orderSeq: 3,
          createdAt: now - 3000,
          content: JSON.stringify({ text: 'Run read demo and hit limit' })
        },
        sid
      ),
      mapPersistedMessageRecord(
        {
          id: 'acp-a-truncated-tokens',
          role: 'assistant',
          status: 'sent',
          orderSeq: 4,
          createdAt: now - 2000,
          updatedAt: now - 2000,
          metadata: JSON.stringify({ truncated: true, stopReason: 'max_tokens' }),
          content: JSON.stringify([
            {
              id: 'tc-unconfirmed-1',
              type: 'tool_call',
              status: 'unconfirmed',
              content: '',
              tool_call: { id: 'tc1', name: 'read_demo', params: '{"path":"demo.txt"}' },
              extra: { unconfirmed: true }
            },
            {
              id: 'blk-partial-1',
              type: 'content',
              status: 'success',
              content: 'Partial answer before token limit...'
            },
            {
              id: 'act-trunc-tokens',
              type: 'action',
              action_type: 'output_truncated',
              status: 'success',
              content: '',
              extra: { truncated: true, stopReason: 'max_tokens', canContinue: true }
            }
          ])
        },
        sid,
        { providerId: 'openai', modelId: 'gpt-5', agentId: 'deepchat' }
      ),
      mapPersistedMessageRecord(
        {
          id: 'acp-a-truncated-turns',
          role: 'assistant',
          status: 'sent',
          orderSeq: 5,
          createdAt: now - 1000,
          updatedAt: now - 1000,
          metadata: JSON.stringify({ truncated: true, stopReason: 'max_turn_requests' }),
          content: JSON.stringify([
            {
              id: 'blk-partial-2',
              type: 'content',
              status: 'success',
              content: 'Partial answer before turn limit...'
            },
            {
              id: 'act-trunc-turns',
              type: 'action',
              action_type: 'output_truncated',
              status: 'success',
              content: '',
              extra: { truncated: true, stopReason: 'max_turn_requests', canContinue: true }
            }
          ])
        },
        sid,
        { providerId: 'openai', modelId: 'gpt-5', agentId: 'deepchat' }
      )
    ]
  }))
  activeSessionId.set(sid)
})

void Storage.getItem('deepchat.nsh.test.seedAcpAgent').then((flag) => {
  if (flag !== '1') return
  agents.set([
    { id: 'deepchat', name: 'DeepChat', type: 'deepchat', enabled: true },
    { id: 'qa-agent', name: 'QA Agent', type: 'acp', enabled: true }
  ])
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

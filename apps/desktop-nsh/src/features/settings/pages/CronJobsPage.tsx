import { effect, Scroll, signal, Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import type { CronJobDelivery, CronJobDeliveryReceipt } from '@shared/cronJobs'
import type { RemoteBindingSummary } from '@shared/types/remote'
import type { SessionListItem, SessionPageCursor } from '@shared/types/agent-interface'
import {
  coreStatus,
  createConfigClient,
  createCronJobsClient,
  createRemoteControlClient,
  createSessionClient,
  offlinePreviewMode
} from '../../../api'
import {
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  InlineError,
  Input,
  pushToast,
  Select,
  Spinner,
  StatusPill,
  Switch,
  TextArea,
  tr
} from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'

interface CronJobRow {
  id: string
  name: string
  cronExpr: string
  timezone: string
  agentId: string | null
  taskPrompt: string
  sessionMode: 'new_session' | 'reuse_session'
  reuseSessionId: string | null
  delivery: CronJobDelivery
  enabled: boolean
  status?: string
  scheduleError?: string | null
  nextRunAt?: number | null
}

interface CronRunRow {
  id: string
  status: string
  scheduledAt: number
  error?: string | null
  outputPreview?: string | null
  receipts: CronJobDeliveryReceipt[]
}

interface RunNowFeedback {
  phase: 'requesting' | 'started' | 'completed' | 'failed'
  message: string
  runId?: string
}

function getLocalTimezone(): string {
  try {
    return new Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC'
  } catch {
    return 'UTC'
  }
}

export function CronJobsPage() {
  const jobs = signal<CronJobRow[]>([])
  const schedulerState = signal<string>('idle')
  const pageError = signal<string | null>(null)
  const agentOptions = signal<Array<{ value: string; title: string }>>([
    { value: 'deepchat', title: 'DeepChat' }
  ])

  // Editor dialog state
  const dialogOpen = signal(false)
  const editingJob = signal<CronJobRow | null>(null)
  const draftName = signal('')
  const draftExpr = signal('0 9 * * 1-5')
  const draftTimezone = signal(getLocalTimezone())
  const draftAgentId = signal('deepchat')
  const draftSessionMode = signal<'new_session' | 'reuse_session'>('new_session')
  const draftReuseSessionId = signal<string | null>(null)
  const draftPrompt = signal('')
  const draftEnabled = signal(true)
  const draftDelivery = signal<CronJobDelivery>({
    targets: [],
    suppressSuccessNotification: false,
    notifyOnFailure: true
  })
  const bindings = signal<RemoteBindingSummary[]>([])
  const bindingError = signal('')
  const loadingBindings = signal(false)
  let bindingRequest = 0
  const loadBindings = async () => {
    const request = ++bindingRequest
    bindings.set([])
    bindingError.set('')
    if (coreStatus().state !== 'ready') return
    loadingBindings.set(true)
    try {
      const client = createRemoteControlClient()
      const channels = await client.listRemoteChannels()
      const lists = await Promise.all(
        channels.filter((c) => c.supportsCronDelivery).map((c) => client.getChannelBindings(c.id))
      )
      if (request === bindingRequest) bindings.set(lists.flat())
    } catch (error) {
      if (request === bindingRequest)
        bindingError.set(error instanceof Error ? error.message : String(error))
    } finally {
      if (request === bindingRequest) loadingBindings.set(false)
    }
  }
  const addBinding = (key: string | null) => {
    const binding = bindings().find((b) => b.endpointKey === key)
    if (!binding || draftDelivery().targets.some((t) => t.channelId === key)) return
    draftDelivery.update((d) => ({
      ...d,
      targets: [
        ...d.targets,
        {
          type: 'remote',
          remoteId: binding.channel,
          channelId: binding.endpointKey,
          mode: 'summary'
        }
      ]
    }))
  }
  const saving = signal(false)
  const dialogError = signal<string | null>(null)

  // K05: Reusable session picker state
  const sessionQuery = signal('')
  const reusableSessions = signal<SessionListItem[]>([])
  const sessionsLoading = signal(false)
  const sessionsLoadingMore = signal(false)
  const sessionsHasMore = signal(false)
  const sessionsNextCursor = signal<SessionPageCursor | null>(null)
  const sessionsLoadError = signal<string | null>(null)
  const resolvedSessionsById = signal<Record<string, SessionListItem | null>>({})
  let sessionLoadSeq = 0
  let sessionResolveSeq = 0

  // K06: Delete confirmation & toggle busy state
  const deleteTarget = signal<CronJobRow | null>(null)
  const deleting = signal(false)
  const togglingJobId = signal<string | null>(null)

  // K07: Run Now explicit lifecycle states
  const runningJobId = signal<string | null>(null)
  const runNowFeedbackByJob = signal<Record<string, RunNowFeedback>>({})

  // Run history inspection
  const inspectedJobId = signal<string | null>(null)
  const jobRuns = signal<CronRunRow[]>([])
  const runsLoadError = signal<string | null>(null)

  let hydrated = false

  const resolveSessionsByIds = async (ids: string[]) => {
    const unique = Array.from(new Set(ids.filter((id) => Boolean(id))))
    if (unique.length === 0 || coreStatus().state !== 'ready') return
    const seq = ++sessionResolveSeq
    try {
      const items = await createSessionClient().getLightweightByIds(unique)
      if (seq !== sessionResolveSeq) return
      const byId = new Map(items.map((item) => [item.id, item]))
      resolvedSessionsById.update((prev) => {
        const next = { ...prev }
        for (const id of unique) {
          next[id] = byId.get(id) ?? null
        }
        return next
      })
    } catch {
      // keep existing cache if lookup fails
    }
  }

  const loadReusableSessions = async (options: {
    agentId: string | null
    query?: string
    cursor?: SessionPageCursor | null
    append?: boolean
    prioritizeSessionId?: string | null
  }) => {
    const { agentId, cursor = null, append = false, prioritizeSessionId = null } = options
    const normalizedQuery = options.query?.trim() ?? ''
    if (!agentId || coreStatus().state !== 'ready') {
      if (!append) {
        reusableSessions.set([])
        sessionsHasMore.set(false)
        sessionsNextCursor.set(null)
      }
      return
    }

    const seq = ++sessionLoadSeq
    sessionsLoadError.set(null)
    if (append) {
      sessionsLoadingMore.set(true)
    } else {
      sessionsLoading.set(true)
      sessionsLoadingMore.set(false)
      sessionsHasMore.set(false)
      sessionsNextCursor.set(null)
    }

    try {
      const response = await createSessionClient().listLightweight({
        agentId,
        includeSubagents: false,
        includeDrafts: false,
        limit: 20,
        ...(normalizedQuery ? { query: normalizedQuery } : {}),
        ...(append && cursor ? { cursor } : {}),
        ...(!append && !normalizedQuery && prioritizeSessionId ? { prioritizeSessionId } : {})
      })
      if (seq !== sessionLoadSeq) return

      resolvedSessionsById.update((prev) => {
        const next = { ...prev }
        for (const item of response.items) {
          next[item.id] = item
        }
        return next
      })

      if (append) {
        const seen = new Set(reusableSessions().map((s) => s.id))
        const appended = response.items.filter((s) => !seen.has(s.id))
        reusableSessions.set([...reusableSessions(), ...appended])
      } else {
        reusableSessions.set(response.items)
      }
      sessionsHasMore.set(response.hasMore)
      sessionsNextCursor.set(response.nextCursor)

      if (
        !append &&
        !normalizedQuery &&
        prioritizeSessionId &&
        !response.items.some((s) => s.id === prioritizeSessionId)
      ) {
        void resolveSessionsByIds([prioritizeSessionId])
      }
    } catch (error) {
      if (seq !== sessionLoadSeq) return
      sessionsLoadError.set(error instanceof Error ? error.message : String(error))
      if (!append) {
        reusableSessions.set([])
      }
    } finally {
      if (seq === sessionLoadSeq) {
        if (append) {
          sessionsLoadingMore.set(false)
        } else {
          sessionsLoading.set(false)
        }
      }
    }
  }

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const [{ jobs: list, schedulerStatus }, agentList] = await Promise.all([
        createCronJobsClient().list(),
        createConfigClient()
          .listAgents({ agentType: 'deepchat' })
          .catch(() => [])
      ])
      pageError.set(null)
      schedulerState.set(schedulerStatus?.state ?? 'idle')
      const mapped: CronJobRow[] = list.map((j) => ({
        id: j.id,
        name: j.name,
        cronExpr: j.cronExpr,
        timezone: j.timezone,
        agentId: j.agentId ?? null,
        taskPrompt: j.taskPrompt ?? j.description ?? '',
        sessionMode: j.sessionMode === 'reuse_session' ? 'reuse_session' : 'new_session',
        reuseSessionId: j.reuseSessionId ?? null,
        delivery: j.delivery,
        enabled: j.enabled,
        status: j.status,
        scheduleError: j.scheduleError,
        nextRunAt: j.nextRunAt ?? null
      }))
      jobs.set(mapped)
      if (agentList.length > 0) {
        agentOptions.set(agentList.map((a) => ({ value: a.id, title: a.name || a.id })))
      }
      const reusedIds = mapped
        .filter((j) => j.sessionMode === 'reuse_session' && Boolean(j.reuseSessionId))
        .map((j) => j.reuseSessionId!)
      if (reusedIds.length > 0) {
        void resolveSessionsByIds(reusedIds)
      }
    } catch (error) {
      pageError.set(error instanceof Error ? error.message : String(error))
    }
  }

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => void refresh())
    } else if (!ready) {
      hydrated = false
    }
  })

  // K05: Reload reusable sessions whenever dialog is open in reuse_session mode for a given agent
  effect(() => {
    const open = dialogOpen()
    const mode = draftSessionMode()
    const agentId = draftAgentId()
    const ready = coreStatus().state === 'ready'
    if (!open || mode !== 'reuse_session' || !ready) return
    const targetId = draftReuseSessionId()
    queueMicrotask(() => {
      void loadReusableSessions({
        agentId,
        query: '',
        prioritizeSessionId: targetId
      })
    })
  })

  const openCreate = () => {
    editingJob.set(null)
    draftName.set('')
    draftExpr.set('0 9 * * 1-5')
    draftTimezone.set(getLocalTimezone())
    draftAgentId.set(agentOptions()[0]?.value ?? 'deepchat')
    draftSessionMode.set('new_session')
    draftReuseSessionId.set(null)
    sessionQuery.set('')
    sessionsLoadError.set(null)
    draftPrompt.set('')
    draftEnabled.set(true)
    draftDelivery.set({ targets: [], suppressSuccessNotification: false, notifyOnFailure: true })
    void loadBindings()
    dialogError.set(null)
    dialogOpen.set(true)
  }

  const openEdit = (job: CronJobRow) => {
    editingJob.set(job)
    draftName.set(job.name)
    draftExpr.set(job.cronExpr)
    draftTimezone.set(job.timezone)
    draftAgentId.set(job.agentId ?? '')
    draftSessionMode.set(job.sessionMode)
    draftReuseSessionId.set(job.sessionMode === 'reuse_session' ? job.reuseSessionId : null)
    sessionQuery.set('')
    sessionsLoadError.set(null)
    draftPrompt.set(job.taskPrompt)
    draftEnabled.set(job.enabled)
    draftDelivery.set(job.delivery)
    void loadBindings()
    dialogError.set(null)
    dialogOpen.set(true)
  }

  const resolveJobReuseSession = (
    reuseSessionId: string | null,
    agentId: string | null
  ): { status: 'auto' | 'loading' | 'valid' | 'unavailable'; session?: SessionListItem } => {
    if (!reuseSessionId) return { status: 'auto' }
    const fromList = reusableSessions().find((s) => s.id === reuseSessionId)
    if (fromList) {
      if (agentId && fromList.agentId !== agentId) return { status: 'unavailable' }
      return { status: 'valid', session: fromList }
    }
    const cache = resolvedSessionsById()
    if (!Object.hasOwn(cache, reuseSessionId)) {
      return { status: 'loading' }
    }
    const cached = cache[reuseSessionId]
    if (!cached) return { status: 'unavailable' }
    if (agentId && cached.agentId !== agentId) return { status: 'unavailable' }
    return { status: 'valid', session: cached }
  }

  const draftTargetSessionState = () =>
    resolveJobReuseSession(draftReuseSessionId(), draftAgentId())

  const saveJob = async () => {
    const name = draftName().trim()
    const cronExpr = draftExpr().trim()
    const taskPrompt = draftPrompt().trim()
    if (!name || !cronExpr || !taskPrompt) {
      dialogError.set(tr('common.error.operationFailed'))
      return
    }

    const original = editingJob()
    const sessionMode = draftSessionMode()
    const reuseSessionId = sessionMode === 'reuse_session' ? draftReuseSessionId() : null
    // A run can assign a session while the editor is open. Only send intentional changes.
    const targetChanged =
      !original ||
      original.agentId !== (draftAgentId() || null) ||
      original.sessionMode !== sessionMode ||
      original.reuseSessionId !== reuseSessionId

    if (targetChanged && reuseSessionId) {
      const resolved = resolveJobReuseSession(reuseSessionId, draftAgentId())
      if (resolved.status === 'unavailable') {
        dialogError.set(tr('settings.cronJobs.fields.sessionUnavailable'))
        return
      }
    }

    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      const msg = 'Core runtime is not ready.'
      dialogError.set(msg)
      pushToast({ title: tr('common.error.operationFailed'), description: msg, tone: 'error' })
      return
    }

    saving.set(true)
    dialogError.set(null)
    try {
      if (coreStatus().state === 'ready') {
        await createCronJobsClient().upsert({
          id: original?.id,
          name,
          enabled: draftEnabled(),
          cronExpr,
          timezone: draftTimezone().trim() || 'UTC',
          agentId: draftAgentId() || null,
          taskPrompt,
          delivery: draftDelivery(),
          sessionMode,
          ...(targetChanged ? { reuseSessionId } : {})
        })
        await refresh()
      } else {
        const id = original?.id ?? `cron-${Date.now()}`
        const nextRow: CronJobRow = {
          id,
          name,
          cronExpr,
          timezone: draftTimezone(),
          agentId: draftAgentId(),
          taskPrompt,
          delivery: draftDelivery(),
          sessionMode,
          reuseSessionId,
          enabled: draftEnabled()
        }
        jobs.update((list) => [...list.filter((j) => j.id !== id), nextRow])
      }
      dialogOpen.set(false)
      pushToast({ title: tr('settings.cronJobs.created'), description: name, tone: 'success' })
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      dialogError.set(msg)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      saving.set(false)
    }
  }

  let runRequest = 0
  const inspectRuns = async (jobId: string) => {
    const request = ++runRequest
    inspectedJobId.set(jobId)
    jobRuns.set([])
    runsLoadError.set(null)
    if (coreStatus().state !== 'ready') return
    try {
      const client = createCronJobsClient()
      const runs = await client.listRuns(jobId, 6)
      const rows = await Promise.all(
        runs.map(async (r) => ({ ...r, receipts: await client.listDeliveries(r.id) }))
      )
      if (request === runRequest && inspectedJobId() === jobId) jobRuns.set(rows)
    } catch (error) {
      if (request === runRequest)
        runsLoadError.set(error instanceof Error ? error.message : String(error))
    }
  }

  // K06: Truthful toggle with rollback on error
  const toggleJob = async (job: CronJobRow, enabled: boolean) => {
    if (togglingJobId() === job.id) return
    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: 'Core runtime is not ready.',
        tone: 'error'
      })
      return
    }

    const prevEnabled = job.enabled
    togglingJobId.set(job.id)
    jobs.update((list) => list.map((item) => (item.id === job.id ? { ...item, enabled } : item)))
    try {
      if (coreStatus().state === 'ready') {
        const res = await createCronJobsClient().toggle(job.id, enabled)
        schedulerState.set(res.schedulerStatus.state)
        await refresh()
      }
    } catch (error) {
      jobs.update((list) =>
        list.map((item) => (item.id === job.id ? { ...item, enabled: prevEnabled } : item))
      )
      const msg = error instanceof Error ? error.message : String(error)
      pageError.set(msg)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      if (togglingJobId() === job.id) togglingJobId.set(null)
    }
  }

  // K06: Delete confirmation -> await Core remove BEFORE mutating list; retain row on failure
  const confirmDeleteJob = async () => {
    const target = deleteTarget()
    if (!target || deleting()) return
    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      const msg = 'Core runtime is not ready.'
      pageError.set(msg)
      deleteTarget.set(null)
      pushToast({ title: tr('common.error.operationFailed'), description: msg, tone: 'error' })
      return
    }

    deleting.set(true)
    try {
      if (coreStatus().state === 'ready') {
        const schedulerStatus = await createCronJobsClient().remove(target.id)
        schedulerState.set(schedulerStatus.state)
      }
      jobs.update((list) => list.filter((item) => item.id !== target.id))
      if (inspectedJobId() === target.id) {
        inspectedJobId.set(null)
        jobRuns.set([])
      }
      deleteTarget.set(null)
      pageError.set(null)
      pushToast({
        title: tr('common.delete'),
        description: target.name,
        tone: 'success',
        durationMs: 2000
      })
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      // Keep job row in place so user can still disable it or retry delete
      deleteTarget.set(null)
      pageError.set(`${target.name}: ${msg}`)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: `${target.name}: ${msg}`,
        tone: 'error'
      })
    } finally {
      deleting.set(false)
    }
  }

  // K07: Run Now explicit requesting / started / completed / failed states without false toasts
  const canRunJob = (job: CronJobRow) =>
    job.enabled &&
    job.status === 'ready' &&
    !job.scheduleError &&
    togglingJobId() !== job.id &&
    runningJobId() !== job.id

  const runJobNow = async (job: CronJobRow) => {
    if (!canRunJob(job)) return
    if (coreStatus().state !== 'ready') {
      const msg = 'Core runtime is not ready.'
      runNowFeedbackByJob.update((prev) => ({
        ...prev,
        [job.id]: { phase: 'failed', message: msg }
      }))
      pushToast({
        title: tr('common.error.operationFailed'),
        description: `${job.name}: ${msg}`,
        tone: 'error'
      })
      return
    }

    runningJobId.set(job.id)
    runNowFeedbackByJob.update((prev) => ({
      ...prev,
      [job.id]: { phase: 'requesting', message: tr('common.loading') }
    }))

    try {
      const res = await createCronJobsClient().runNow(job.id)
      schedulerState.set(res.schedulerStatus.state)
      jobs.update((list) =>
        list.map((item) =>
          item.id === job.id
            ? {
                ...item,
                status: res.job.status,
                sessionMode: res.job.sessionMode,
                reuseSessionId: res.job.reuseSessionId,
                nextRunAt: res.job.nextRunAt ?? null,
                enabled: res.job.enabled
              }
            : item
        )
      )
      if (res.job.reuseSessionId) void resolveSessionsByIds([res.job.reuseSessionId])

      if (res.run.status === 'failed' || res.run.status === 'cancelled') {
        const reason = res.run.error || res.run.status
        runNowFeedbackByJob.update((prev) => ({
          ...prev,
          [job.id]: { phase: 'failed', message: reason, runId: res.run.id }
        }))
        pushToast({
          title: tr('common.error.operationFailed'),
          description: `${job.name}: ${reason}`,
          tone: 'error'
        })
      } else if (res.run.status === 'completed') {
        runNowFeedbackByJob.update((prev) => ({
          ...prev,
          [job.id]: {
            phase: 'completed',
            message: tr('settings.cronJobs.runNowSuccess'),
            runId: res.run.id
          }
        }))
        pushToast({
          title: tr('settings.cronJobs.runNowSuccess'),
          description: job.name,
          tone: 'success'
        })
      } else {
        runNowFeedbackByJob.update((prev) => ({
          ...prev,
          [job.id]: {
            phase: 'started',
            message: `${tr('settings.cronJobs.status.running')} (${res.run.status})`,
            runId: res.run.id
          }
        }))
        pushToast({
          title: `${job.name}: ${tr('settings.cronJobs.status.running')}`,
          tone: 'info'
        })
      }

      await inspectRuns(job.id)
    } catch (error) {
      const reason = error instanceof Error ? error.message : String(error)
      runNowFeedbackByJob.update((prev) => ({
        ...prev,
        [job.id]: { phase: 'failed', message: reason }
      }))
      pushToast({
        title: tr('common.error.operationFailed'),
        description: `${job.name}: ${reason}`,
        tone: 'error'
      })
    } finally {
      if (runningJobId() === job.id) {
        runningJobId.set(null)
      }
    }
  }

  const describeJobSessionBadge = (job: CronJobRow): { label: string; unavailable: boolean } => {
    if (job.sessionMode !== 'reuse_session') {
      return { label: tr('settings.cronJobs.fields.newSessionEachRun'), unavailable: false }
    }
    if (!job.reuseSessionId) {
      return {
        label: `${tr('settings.cronJobs.fields.reuseSession')}: ${tr('settings.cronJobs.fields.createSessionOnFirstRun')}`,
        unavailable: false
      }
    }
    const resolved = resolveJobReuseSession(job.reuseSessionId, job.agentId)
    if (resolved.status === 'valid' && resolved.session) {
      return {
        label: `${tr('settings.cronJobs.fields.targetSession')}: ${resolved.session.title || resolved.session.id}`,
        unavailable: false
      }
    }
    if (resolved.status === 'unavailable') {
      return {
        label: `${tr('settings.cronJobs.fields.sessionUnavailable')} (${job.reuseSessionId})`,
        unavailable: true
      }
    }
    return {
      label: `${tr('settings.cronJobs.fields.targetSession')}: ${job.reuseSessionId}`,
      unavailable: false
    }
  }

  return (
    <SettingsPageShell
      title={tr('settings.cronJobs.title')}
      description={tr('settings.cronJobs.description')}
      action={
        <View class="flex-row items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label={tr('settings.cronJobs.actions.reconcile')}
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createCronJobsClient()
                  .reconcileScheduler('manual')
                  .then(() => refresh())
                  .catch((error) => {
                    const msg = error instanceof Error ? error.message : String(error)
                    pageError.set(msg)
                    pushToast({
                      title: tr('common.error.operationFailed'),
                      description: msg,
                      tone: 'error'
                    })
                  })
              }
            }}
          />
          <Button
            variant="primary"
            size="sm"
            icon="plus"
            label={tr('settings.cronJobs.actions.newJob')}
            onPress={openCreate}
          />
        </View>
      }
    >
      <If when={Boolean(pageError())}>
        <InlineError message={pageError()!} />
      </If>

      <SettingsSectionCard
        title={`${tr('settings.cronJobs.title')} (${jobs().length})`}
        action={
          <StatusPill
            status={schedulerState() === 'running' ? 'connected' : 'idle'}
            label={schedulerState()}
          />
        }
      >
        <If when={jobs().length === 0}>
          <Text class="text-xs text-muted-foreground">{tr('settings.cronJobs.empty')}</Text>
        </If>
        <Each of={jobs()}>
          {(job) => (
            <View class="rounded-lg border border-border bg-background p-3 gap-2">
              <View class="flex-row items-center justify-between gap-2">
                <View class="flex-row items-center gap-2 flex-1 min-w-0 flex-wrap">
                  <Text class="text-sm font-medium text-foreground truncate">{job().name}</Text>
                  <Badge label={job().cronExpr} variant="outline" />
                  <If when={Boolean(job().status)}>
                    <Badge label={job().status!} variant="secondary" />
                  </If>
                </View>
                <Switch
                  checked={job().enabled}
                  disabled={togglingJobId() === job().id}
                  onChange={(v) => void toggleJob(job(), v)}
                />
              </View>

              <Text class="text-xs text-muted-foreground">
                {job().taskPrompt.length > 180
                  ? `${job().taskPrompt.slice(0, 180).trimEnd()}…`
                  : job().taskPrompt}
              </Text>

              <View class="flex-row items-center gap-2 flex-wrap">
                <Badge
                  label={describeJobSessionBadge(job()).label}
                  variant={describeJobSessionBadge(job()).unavailable ? 'destructive' : 'outline'}
                />
                <If when={Boolean(job().nextRunAt)}>
                  <Text class="text-xs text-muted-foreground">
                    {tr('settings.cronJobs.nextRunAt')}:{' '}
                    {new Date(job().nextRunAt!).toLocaleString()}
                  </Text>
                </If>
              </View>

              {/* K07: Per-job Run Now explicit status / failure reason */}
              <If when={Boolean(runNowFeedbackByJob()[job().id])}>
                <View class="gap-1">
                  <If when={runNowFeedbackByJob()[job().id]?.phase === 'failed'}>
                    <InlineError message={runNowFeedbackByJob()[job().id]!.message} />
                  </If>
                  <If when={runNowFeedbackByJob()[job().id]?.phase !== 'failed'}>
                    <View class="flex-row items-center gap-1.5">
                      <Badge
                        label={runNowFeedbackByJob()[job().id]!.message}
                        variant={
                          runNowFeedbackByJob()[job().id]!.phase === 'completed'
                            ? 'secondary'
                            : 'info'
                        }
                      />
                    </View>
                  </If>
                </View>
              </If>

              <View class="flex-row items-center gap-1.5 flex-wrap">
                <Button
                  variant="outline"
                  size="sm"
                  icon="play"
                  label={tr('settings.cronJobs.actions.runNow')}
                  loading={runningJobId() === job().id}
                  disabled={!canRunJob(job())}
                  onPress={() => void runJobNow(job())}
                />
                <Button
                  variant="outline"
                  size="sm"
                  icon="edit-3"
                  label={tr('settings.cronJobs.detail.editTitle')}
                  onPress={() => openEdit(job())}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  icon="history"
                  label={tr('settings.cronJobs.detail.historyTitle')}
                  onPress={() => void inspectRuns(job().id)}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  icon="trash-2"
                  label={tr('common.delete')}
                  onPress={() => deleteTarget.set(job())}
                />
              </View>
            </View>
          )}
        </Each>
      </SettingsSectionCard>

      <If when={Boolean(inspectedJobId())}>
        <SettingsSectionCard title={tr('settings.cronJobs.detail.historyTitle')}>
          <If when={Boolean(runsLoadError())}>
            <InlineError message={runsLoadError()!} />
          </If>
          <If when={!runsLoadError() && jobRuns().length === 0}>
            <Text class="text-xs text-muted-foreground">
              {tr('settings.cronJobs.detail.noRuns')}
            </Text>
          </If>
          <Each of={jobRuns()}>
            {(run) => (
              <View class="rounded-md border border-border bg-background p-2.5 gap-1">
                <View class="flex-row items-center justify-between gap-2">
                  <Badge
                    label={run().status}
                    variant={run().status === 'failed' ? 'destructive' : 'outline'}
                  />
                  <Text class="text-xs text-muted-foreground">
                    {new Date(run().scheduledAt).toLocaleString()}
                  </Text>
                </View>
                <Each of={run().receipts}>
                  {(receipt) => (
                    <Text
                      class={
                        receipt().status === 'failed'
                          ? 'text-xs text-destructive'
                          : 'text-xs text-muted-foreground'
                      }
                    >
                      {receipt().target.channelId} ·{' '}
                      {receipt().status === 'success'
                        ? tr('settings.cronJobs.fields.deliverySuccess')
                        : tr('settings.cronJobs.fields.deliveryFailed')}{' '}
                      {receipt().error ?? receipt().remoteMessageId ?? ''}
                    </Text>
                  )}
                </Each>
                <If when={Boolean(run().error || run().outputPreview)}>
                  <Text
                    class={
                      run().error ? 'text-xs text-destructive' : 'text-xs text-muted-foreground'
                    }
                  >
                    {run().error || run().outputPreview}
                  </Text>
                </If>
              </View>
            )}
          </Each>
        </SettingsSectionCard>
      </If>

      <Dialog
        open={dialogOpen()}
        width={560}
        title={
          editingJob()
            ? tr('settings.cronJobs.detail.editTitle')
            : tr('settings.cronJobs.detail.createTitle')
        }
        onClose={() => dialogOpen.set(false)}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              onPress={() => dialogOpen.set(false)}
            />
            <Button
              variant="primary"
              label={tr('common.save')}
              loading={saving()}
              onPress={() => void saveJob()}
            />
          </>
        }
      >
        <Scroll style={{ maxHeight: 460 }}>
          <View class="gap-3">
            <If when={Boolean(dialogError())}>
              <InlineError message={dialogError()!} />
            </If>

            <Input
              label={tr('settings.cronJobs.fields.name')}
              value={draftName()}
              placeholder={tr('settings.cronJobs.defaults.name')}
              onChange={(v) => draftName.set(v)}
            />
            <View class="flex-row gap-2">
              <Input
                label={tr('settings.cronJobs.fields.cronExpr')}
                value={draftExpr()}
                placeholder="0 9 * * 1-5"
                class="flex-1"
                onChange={(v) => draftExpr.set(v)}
              />
              <Input
                label={tr('settings.cronJobs.fields.timezone')}
                value={draftTimezone()}
                placeholder="Asia/Shanghai"
                class="flex-1"
                onChange={(v) => draftTimezone.set(v)}
              />
            </View>
            <View class="flex-row gap-2">
              <View class="flex-1">
                <Select
                  label={tr('settings.cronJobs.fields.agent')}
                  value={draftAgentId()}
                  items={agentOptions()}
                  onChange={(v) => {
                    if (!v || v === draftAgentId()) return
                    draftAgentId.set(v)
                    // Clear incompatible reuseSessionId when changing agent
                    if (draftReuseSessionId()) {
                      const resolved = resolveJobReuseSession(draftReuseSessionId(), v)
                      if (resolved.status === 'unavailable') {
                        draftReuseSessionId.set(null)
                      }
                    }
                  }}
                />
              </View>
              <View class="flex-1">
                <Select
                  label={tr('settings.cronJobs.fields.sessionMode')}
                  value={draftSessionMode()}
                  items={[
                    {
                      value: 'new_session',
                      title: tr('settings.cronJobs.fields.newSessionEachRun')
                    },
                    { value: 'reuse_session', title: tr('settings.cronJobs.fields.reuseSession') }
                  ]}
                  onChange={(v) => {
                    if (v === 'new_session') {
                      draftSessionMode.set('new_session')
                      // K05: Switching to new_session clears inapplicable reuseSessionId
                      draftReuseSessionId.set(null)
                      sessionQuery.set('')
                    } else if (v === 'reuse_session') {
                      draftSessionMode.set('reuse_session')
                    }
                  }}
                />
              </View>
            </View>

            {/* K05: Target reusable session picker */}
            <If when={draftSessionMode() === 'reuse_session'}>
              <View class="rounded-lg border border-border bg-background p-3 gap-2">
                <View class="flex-row items-center justify-between gap-2">
                  <Text class="text-xs font-medium text-foreground">
                    {tr('settings.cronJobs.fields.targetSession')}
                  </Text>
                  <If when={sessionsLoading()}>
                    <Spinner size={14} />
                  </If>
                </View>

                <If when={draftTargetSessionState().status === 'unavailable'}>
                  <InlineError
                    message={`${tr('settings.cronJobs.fields.sessionUnavailable')} (${draftReuseSessionId()})`}
                  />
                </If>

                <If when={Boolean(sessionsLoadError())}>
                  <View class="gap-1.5">
                    <InlineError message={sessionsLoadError()!} />
                    <Button
                      variant="outline"
                      size="sm"
                      icon="refresh-cw"
                      label={tr('common.retry')}
                      onPress={() =>
                        void loadReusableSessions({
                          agentId: draftAgentId(),
                          query: sessionQuery(),
                          prioritizeSessionId: draftReuseSessionId()
                        })
                      }
                    />
                  </View>
                </If>

                <View class="flex-row items-center gap-1.5">
                  <Input
                    value={sessionQuery()}
                    placeholder={tr('settings.cronJobs.fields.searchSessionPlaceholder')}
                    class="flex-1"
                    onChange={(v) => {
                      sessionQuery.set(v)
                      void loadReusableSessions({
                        agentId: draftAgentId(),
                        query: v,
                        prioritizeSessionId: draftReuseSessionId()
                      })
                    }}
                  />
                  <If when={Boolean(sessionQuery().trim())}>
                    <Button
                      variant="ghost"
                      size="sm"
                      icon="x"
                      label={tr('settings.cronJobs.fields.clearSessionSearch')}
                      onPress={() => {
                        sessionQuery.set('')
                        void loadReusableSessions({
                          agentId: draftAgentId(),
                          query: '',
                          prioritizeSessionId: draftReuseSessionId()
                        })
                      }}
                    />
                  </If>
                </View>

                <Scroll style={{ maxHeight: 168 }}>
                  <View class="gap-1">
                    <BaseButton
                      onPress={() => {
                        draftReuseSessionId.set(null)
                        dialogError.set(null)
                      }}
                      class={
                        draftReuseSessionId() === null
                          ? 'rounded-md border border-primary bg-accent px-2.5 py-2'
                          : 'rounded-md border border-border bg-card px-2.5 py-2 hover:bg-accent'
                      }
                    >
                      <View class="flex-row items-center justify-between gap-2">
                        <Text class="text-xs font-medium text-foreground">
                          {tr('settings.cronJobs.fields.createSessionOnFirstRun')}
                        </Text>
                        <If when={draftReuseSessionId() === null}>
                          <Badge label="✓" variant="info" />
                        </If>
                      </View>
                    </BaseButton>

                    <If
                      when={
                        Boolean(draftReuseSessionId()) &&
                        draftTargetSessionState().status === 'valid' &&
                        !reusableSessions().some((s) => s.id === draftReuseSessionId())
                      }
                    >
                      <BaseButton
                        onPress={() => dialogError.set(null)}
                        class="rounded-md border border-primary bg-accent px-2.5 py-2"
                      >
                        <View class="flex-row items-center justify-between gap-2">
                          <View class="flex-1 min-w-0">
                            <Text class="text-xs font-medium text-foreground truncate">
                              {draftTargetSessionState().session?.title || draftReuseSessionId()!}
                            </Text>
                            <Text class="text-xs text-muted-foreground truncate">
                              {draftReuseSessionId()!}
                            </Text>
                          </View>
                          <Badge label="✓" variant="info" />
                        </View>
                      </BaseButton>
                    </If>

                    <Each of={reusableSessions()}>
                      {(session) => (
                        <BaseButton
                          onPress={() => {
                            draftReuseSessionId.set(session().id)
                            dialogError.set(null)
                          }}
                          class={
                            draftReuseSessionId() === session().id
                              ? 'rounded-md border border-primary bg-accent px-2.5 py-2'
                              : 'rounded-md border border-border bg-card px-2.5 py-2 hover:bg-accent'
                          }
                        >
                          <View class="flex-row items-center justify-between gap-2">
                            <View class="flex-1 min-w-0">
                              <Text class="text-xs font-medium text-foreground truncate">
                                {session().title || session().id}
                              </Text>
                              <If when={Boolean(session().projectDir)}>
                                <Text class="text-xs text-muted-foreground truncate">
                                  {session().projectDir!}
                                </Text>
                              </If>
                            </View>
                            <If when={draftReuseSessionId() === session().id}>
                              <Badge label="✓" variant="info" />
                            </If>
                          </View>
                        </BaseButton>
                      )}
                    </Each>

                    <If when={!sessionsLoading() && reusableSessions().length === 0}>
                      <Text class="text-xs text-muted-foreground px-1 py-1">
                        {sessionQuery().trim()
                          ? tr('settings.cronJobs.fields.noMatchingSessions', {
                              query: sessionQuery().trim()
                            })
                          : tr('settings.cronJobs.fields.noReusableSessions')}
                      </Text>
                    </If>
                  </View>
                </Scroll>

                <If when={sessionsHasMore()}>
                  <Button
                    variant="ghost"
                    size="sm"
                    label={tr('settings.cronJobs.fields.loadMoreSessions')}
                    loading={sessionsLoadingMore()}
                    onPress={() =>
                      void loadReusableSessions({
                        agentId: draftAgentId(),
                        query: sessionQuery(),
                        cursor: sessionsNextCursor(),
                        append: true
                      })
                    }
                  />
                </If>
              </View>
            </If>

            <TextArea
              label={tr('settings.cronJobs.fields.taskPrompt')}
              value={draftPrompt()}
              placeholder={tr('settings.cronJobs.detail.promptPlaceholder')}
              minHeight={88}
              onChange={(v) => draftPrompt.set(v)}
            />
            <View class="gap-2">
              <Text class="text-xs font-medium text-foreground">
                {tr('settings.cronJobs.fields.remoteDelivery')}
              </Text>
              <If when={loadingBindings()}>
                <Spinner size={14} />
              </If>
              <If when={Boolean(bindingError())}>
                <InlineError message={bindingError()} />
              </If>
              <If when={!loadingBindings() && !bindingError() && bindings().length === 0}>
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.cronJobs.fields.noRemoteChannels')}
                </Text>
              </If>
              <If when={bindings().length > 0}>
                <Select
                  searchable
                  value={null}
                  placeholder={tr('settings.cronJobs.fields.remoteChannel')}
                  items={bindings().map((b) => ({
                    value: b.endpointKey,
                    title: b.endpointKey,
                    disabled: draftDelivery().targets.some((t) => t.channelId === b.endpointKey)
                  }))}
                  onChange={addBinding}
                />
              </If>
              <Each of={draftDelivery().targets}>
                {(target) => (
                  <View class="flex-row gap-2 items-center">
                    <Text class="flex-1 text-xs text-foreground">{target().channelId}</Text>
                    <Select
                      value={target().mode}
                      items={[
                        { value: 'summary', title: tr('settings.cronJobs.fields.summary') },
                        { value: 'full', title: tr('settings.cronJobs.fields.full') }
                      ]}
                      onChange={(mode) => {
                        if (mode !== 'summary' && mode !== 'full') return
                        draftDelivery.update((d) => ({
                          ...d,
                          targets: d.targets.map((t) =>
                            t.channelId === target().channelId ? { ...t, mode } : t
                          )
                        }))
                      }}
                    />
                    <Button
                      size="sm"
                      variant="ghost"
                      label={tr('common.delete')}
                      onPress={() =>
                        draftDelivery.update((d) => ({
                          ...d,
                          targets: d.targets.filter((t) => t.channelId !== target().channelId)
                        }))
                      }
                    />
                  </View>
                )}
              </Each>
              <If when={draftDelivery().targets.length > 0}>
                <View class="flex-row items-center gap-2">
                  <Switch
                    checked={!draftDelivery().suppressSuccessNotification}
                    onChange={(v) =>
                      draftDelivery.update((d) => ({ ...d, suppressSuccessNotification: !v }))
                    }
                  />
                  <Text class="text-xs text-foreground">
                    {tr('settings.cronJobs.fields.notifySuccess')}
                  </Text>
                  <Switch
                    checked={draftDelivery().notifyOnFailure}
                    onChange={(v) => draftDelivery.update((d) => ({ ...d, notifyOnFailure: v }))}
                  />
                  <Text class="text-xs text-foreground">
                    {tr('settings.cronJobs.fields.notifyFailure')}
                  </Text>
                </View>
              </If>
            </View>
          </View>
        </Scroll>
      </Dialog>

      {/* K06: Confirm delete cron job */}
      <ConfirmDialog
        open={Boolean(deleteTarget())}
        title={tr('common.delete')}
        description={
          deleteTarget()
            ? tr('settings.cronJobs.detail.deleteConfirm', { name: deleteTarget()!.name })
            : ''
        }
        confirmLabel={tr('common.delete')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={deleting()}
        onConfirm={() => void confirmDeleteJob()}
        onCancel={() => {
          if (!deleting()) deleteTarget.set(null)
        }}
      />
    </SettingsPageShell>
  )
}

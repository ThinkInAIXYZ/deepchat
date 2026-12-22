import { effect, signal, Text, View } from 'nsh'
import { coreStatus, createConfigClient, createCronJobsClient } from '../../../api'
import {
  Badge,
  Button,
  Dialog,
  Input,
  pushToast,
  Select,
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
  enabled: boolean
  status?: string
  nextRunAt?: number | null
}

interface CronRunRow {
  id: string
  status: string
  scheduledAt: number
  error?: string | null
  outputPreview?: string | null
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
  const agentOptions = signal<Array<{ value: string; title: string }>>([
    { value: 'deepchat', title: 'DeepChat' }
  ])
  const dialogOpen = signal(false)
  const editingJobId = signal<string | null>(null)
  const draftName = signal('')
  const draftExpr = signal('0 9 * * 1-5')
  const draftTimezone = signal(getLocalTimezone())
  const draftAgentId = signal('deepchat')
  const draftSessionMode = signal<'new_session' | 'reuse_session'>('new_session')
  const draftPrompt = signal('')
  const draftEnabled = signal(true)
  const saving = signal(false)
  const inspectedJobId = signal<string | null>(null)
  const jobRuns = signal<CronRunRow[]>([])
  let hydrated = false

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const [{ jobs: list, schedulerStatus }, agentList] = await Promise.all([
        createCronJobsClient().list(),
        createConfigClient()
          .listAgents({ agentType: 'deepchat' })
          .catch(() => [])
      ])
      schedulerState.set(schedulerStatus?.state ?? 'idle')
      jobs.set(
        list.map((j) => ({
          id: j.id,
          name: j.name,
          cronExpr: j.cronExpr,
          timezone: j.timezone,
          agentId: j.agentId ?? null,
          taskPrompt: j.taskPrompt ?? j.description ?? '',
          sessionMode: j.sessionMode === 'reuse_session' ? 'reuse_session' : 'new_session',
          enabled: j.enabled,
          status: j.status,
          nextRunAt: j.nextRunAt ?? null
        }))
      )
      if (agentList.length > 0) {
        agentOptions.set(agentList.map((a) => ({ value: a.id, title: a.name || a.id })))
      }
    } catch {
      // ignore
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

  const openCreate = () => {
    editingJobId.set(null)
    draftName.set('')
    draftExpr.set('0 9 * * 1-5')
    draftTimezone.set(getLocalTimezone())
    draftAgentId.set(agentOptions()[0]?.value ?? 'deepchat')
    draftSessionMode.set('new_session')
    draftPrompt.set('')
    draftEnabled.set(true)
    dialogOpen.set(true)
  }

  const openEdit = (job: CronJobRow) => {
    editingJobId.set(job.id)
    draftName.set(job.name)
    draftExpr.set(job.cronExpr)
    draftTimezone.set(job.timezone)
    draftAgentId.set(job.agentId ?? agentOptions()[0]?.value ?? 'deepchat')
    draftSessionMode.set(job.sessionMode)
    draftPrompt.set(job.taskPrompt)
    draftEnabled.set(job.enabled)
    dialogOpen.set(true)
  }

  const saveJob = async () => {
    const name = draftName().trim()
    const cronExpr = draftExpr().trim()
    const taskPrompt = draftPrompt().trim()
    if (!name || !cronExpr || !taskPrompt) return

    saving.set(true)
    try {
      if (coreStatus().state === 'ready') {
        await createCronJobsClient().upsert({
          id: editingJobId() ?? undefined,
          name,
          description: null,
          enabled: draftEnabled(),
          cronExpr,
          timezone: draftTimezone().trim() || 'UTC',
          agentId: draftAgentId() || null,
          taskPrompt,
          sessionMode: draftSessionMode()
        })
        await refresh()
      } else {
        const id = editingJobId() ?? `cron-${Date.now()}`
        const nextRow: CronJobRow = {
          id,
          name,
          cronExpr,
          timezone: draftTimezone(),
          agentId: draftAgentId(),
          taskPrompt,
          sessionMode: draftSessionMode(),
          enabled: draftEnabled()
        }
        jobs.update((list) => [...list.filter((j) => j.id !== id), nextRow])
      }
      dialogOpen.set(false)
      pushToast({ title: tr('settings.cronJobs.created'), description: name, tone: 'success' })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      saving.set(false)
    }
  }

  const inspectRuns = async (jobId: string) => {
    inspectedJobId.set(jobId)
    if (coreStatus().state !== 'ready') return
    try {
      const res = await createCronJobsClient().listRuns(jobId, 6)
      jobRuns.set(
        (res ?? []).map((r) => ({
          id: r.id,
          status: r.status,
          scheduledAt: r.scheduledAt,
          error: r.error,
          outputPreview: r.outputPreview
        }))
      )
    } catch {
      jobRuns.set([])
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
                  onChange={(v) => {
                    jobs.update((list) =>
                      list.map((item) => (item.id === job().id ? { ...item, enabled: v } : item))
                    )
                    if (coreStatus().state === 'ready') {
                      void createCronJobsClient()
                        .toggle(job().id, v)
                        .then(() => refresh())
                        .catch(() => {})
                    }
                  }}
                />
              </View>
              <Text class="text-xs text-muted-foreground">
                {job().taskPrompt.length > 180
                  ? `${job().taskPrompt.slice(0, 180).trimEnd()}…`
                  : job().taskPrompt}
              </Text>
              <If when={Boolean(job().nextRunAt)}>
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.cronJobs.nextRunAt')}: {new Date(job().nextRunAt!).toLocaleString()}
                </Text>
              </If>
              <View class="flex-row items-center gap-1.5 flex-wrap">
                <Button
                  variant="outline"
                  size="sm"
                  icon="play"
                  label={tr('settings.cronJobs.actions.runNow')}
                  onPress={() => {
                    if (coreStatus().state === 'ready') {
                      void createCronJobsClient()
                        .runNow(job().id)
                        .then(() => inspectRuns(job().id))
                        .catch(() => {})
                    }
                    pushToast({ title: job().name, tone: 'info' })
                  }}
                />
                <Button
                  variant="outline"
                  size="sm"
                  icon="edit-3"
                  label={tr('promptSetting.editTitle')}
                  onPress={() => openEdit(job())}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  icon="history"
                  label={tr('settings.cronJobs.actions.schedulerDetails')}
                  onPress={() => void inspectRuns(job().id)}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  icon="trash-2"
                  label={tr('settings.mcp.removeServer')}
                  onPress={() => {
                    jobs.update((list) => list.filter((item) => item.id !== job().id))
                    if (coreStatus().state === 'ready') {
                      void createCronJobsClient()
                        .remove(job().id)
                        .catch(() => {})
                    }
                  }}
                />
              </View>
            </View>
          )}
        </Each>
      </SettingsSectionCard>

      <If when={Boolean(inspectedJobId())}>
        <SettingsSectionCard title={tr('settings.cronJobs.actions.schedulerDetails')}>
          <If when={jobRuns().length === 0}>
            <Text class="text-xs text-muted-foreground">{tr('settings.cronJobs.none')}</Text>
          </If>
          <Each of={jobRuns()}>
            {(run) => (
              <View class="rounded-md border border-border bg-background p-2.5 gap-1">
                <View class="flex-row items-center justify-between gap-2">
                  <Badge label={run().status} variant="outline" />
                  <Text class="text-xs text-muted-foreground">
                    {new Date(run().scheduledAt).toLocaleString()}
                  </Text>
                </View>
                <If when={Boolean(run().error || run().outputPreview)}>
                  <Text class="text-xs text-muted-foreground">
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
        width={520}
        title={
          editingJobId() ? tr('promptSetting.editTitle') : tr('settings.cronJobs.actions.newJob')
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
        <View class="gap-3">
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
                  if (v) draftAgentId.set(v)
                }}
              />
            </View>
            <View class="flex-1">
              <Select
                label={tr('settings.cronJobs.fields.sessionMode')}
                value={draftSessionMode()}
                items={[
                  { value: 'new_session', title: tr('settings.cronJobs.fields.newSessionEachRun') },
                  { value: 'reuse_session', title: tr('settings.cronJobs.fields.reuseSession') }
                ]}
                onChange={(v) => {
                  if (v === 'new_session' || v === 'reuse_session') draftSessionMode.set(v)
                }}
              />
            </View>
          </View>
          <TextArea
            label={tr('settings.cronJobs.fields.taskPrompt')}
            value={draftPrompt()}
            minHeight={88}
            onChange={(v) => draftPrompt.set(v)}
          />
        </View>
      </Dialog>
    </SettingsPageShell>
  )
}

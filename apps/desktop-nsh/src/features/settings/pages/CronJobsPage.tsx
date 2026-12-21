import { signal, Text, View } from 'nsh'
import { coreStatus, createCronJobsClient } from '../../../api'
import { Badge, Button, Dialog, Input, pushToast, Switch, TextArea } from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'

interface CronJobRow {
  id: string
  name: string
  cronExpr: string
  prompt: string
  enabled: boolean
  lastStatus?: string
}

export function CronJobsPage() {
  const jobs = signal<CronJobRow[]>([])
  const dialogOpen = signal(false)
  const draftName = signal('')
  const draftExpr = signal('0 9 * * 1-5')
  const draftPrompt = signal('')

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const { jobs: list } = await createCronJobsClient().list()
      jobs.set(
        list.map((j) => ({
          id: j.id,
          name: j.name,
          cronExpr: j.cronExpr,
          prompt: j.description ?? '',
          enabled: j.enabled,
          lastStatus: j.status
        }))
      )
    } catch {
      // ignore
    }
  }

  if (coreStatus().state === 'ready') {
    void refresh()
  }

  const addJob = () => {
    const name = draftName().trim()
    const expr = draftExpr().trim()
    const prompt = draftPrompt().trim()
    if (!name || !expr || !prompt) return
    jobs.update((list) => [
      ...list,
      { id: `cron-${Date.now()}`, name, cronExpr: expr, prompt, enabled: true }
    ])
    draftName.set('')
    draftPrompt.set('')
    dialogOpen.set(false)
    pushToast({ title: `Scheduled "${name}"`, tone: 'success', durationMs: 2000 })
  }

  return (
    <SettingsPageShell
      title="Scheduled Tasks (Cron Jobs)"
      description="Automate recurring DeepChat prompts with timezone-aware cron schedules and run logs."
      action={
        <Button
          variant="primary"
          size="sm"
          icon="plus"
          label="New Schedule"
          onPress={() => dialogOpen.set(true)}
        />
      }
    >
      <SettingsSectionCard title={`Scheduled Jobs (${jobs().length})`}>
        <If when={jobs().length === 0}>
          <Text class="text-xs text-muted-foreground">No scheduled tasks configured yet.</Text>
        </If>
        <Each of={jobs()}>
          {(job) => (
            <View class="rounded-lg border border-border bg-background p-3 gap-2">
              <View class="flex-row items-center justify-between gap-2">
                <View class="flex-row items-center gap-2 flex-1">
                  <Text class="text-sm font-medium text-foreground">{job().name}</Text>
                  <Badge label={job().cronExpr} variant="outline" />
                  <If when={job().lastStatus}>
                    {(st) => <Badge label={st()} variant="secondary" />}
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
                        .catch(() => {})
                    }
                  }}
                />
              </View>
              <Text class="text-xs text-muted-foreground">{job().prompt}</Text>
              <View class="flex-row gap-1.5">
                <Button
                  variant="outline"
                  size="sm"
                  icon="play"
                  label="Run Now"
                  onPress={() => {
                    if (coreStatus().state === 'ready') {
                      void createCronJobsClient()
                        .runNow(job().id)
                        .catch(() => {})
                    }
                    pushToast({ title: `Triggered "${job().name}"`, tone: 'info' })
                  }}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  icon="trash-2"
                  label="Delete"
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

      <Dialog
        open={dialogOpen()}
        title="New Scheduled Task"
        onClose={() => dialogOpen.set(false)}
        footer={
          <>
            <Button variant="outline" label="Cancel" onPress={() => dialogOpen.set(false)} />
            <Button variant="primary" label="Create" onPress={addJob} />
          </>
        }
      >
        <View class="gap-3">
          <Input
            label="Task Name"
            value={draftName()}
            placeholder="Daily PR Summary"
            onChange={(v) => draftName.set(v)}
          />
          <Input
            label="Cron Expression (5-field)"
            value={draftExpr()}
            placeholder="0 9 * * 1-5"
            onChange={(v) => draftExpr.set(v)}
          />
          <TextArea
            label="Prompt"
            value={draftPrompt()}
            minHeight={80}
            onChange={(v) => draftPrompt.set(v)}
          />
        </View>
      </Dialog>
    </SettingsPageShell>
  )
}

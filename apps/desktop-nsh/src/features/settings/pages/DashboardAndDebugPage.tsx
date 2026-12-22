import { effect, Scroll, signal, Text, token, View } from 'nsh'
import { Bar, Grid, Plot, PlotAxis } from 'nsh/base/plot'
import { coreStatus, createSessionClient, offlinePreviewMode } from '../../../api'
import { currentLocale } from '../../../stores/app'
import { Button, Icon, InlineError, Skeleton, tr } from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'

interface DashboardSummary {
  messageCount: number
  sessionCount: number
  inputTokens: number
  outputTokens: number
  totalTokens: number
  cachedInputTokens: number
  cacheHitRate: number
  mostActiveDay: {
    date: string | null
    messageCount: number
  }
}

interface CalendarDay {
  date: string
  messageCount: number
  inputTokens: number
  outputTokens: number
  totalTokens: number
  cachedInputTokens: number
  level: 0 | 1 | 2 | 3 | 4
}

interface BreakdownItem {
  id: string
  label: string
  messageCount: number
  inputTokens: number
  outputTokens: number
  totalTokens: number
  cachedInputTokens: number
}

interface CategoryItem {
  id: 'chat' | 'compaction'
  eventCount: number
  knownUsageCount: number
  unknownUsageCount: number
  inputTokens: number
  outputTokens: number
  totalTokens: number
}

interface DashboardState {
  recordingStartedAt: number | null
  backfillStatus: { status: string; error?: string | null }
  summary: DashboardSummary
  calendar: CalendarDay[]
  providerBreakdown: BreakdownItem[]
  modelBreakdown: BreakdownItem[]
  categoryBreakdown: CategoryItem[]
}

const MS_PER_DAY = 24 * 60 * 60 * 1000
const CELL_SIZE = 9
const CELL_GAP = 2
const CELL_PITCH = CELL_SIZE + CELL_GAP

const EMPTY_DASHBOARD: DashboardState = {
  recordingStartedAt: null,
  backfillStatus: { status: 'idle' },
  summary: {
    messageCount: 0,
    sessionCount: 0,
    inputTokens: 0,
    outputTokens: 0,
    totalTokens: 0,
    cachedInputTokens: 0,
    cacheHitRate: 0,
    mostActiveDay: { date: null, messageCount: 0 }
  },
  calendar: [],
  providerBreakdown: [],
  modelBreakdown: [],
  categoryBreakdown: []
}

const FALLBACK_DASHBOARD: DashboardState = {
  recordingStartedAt: Date.now() - 14 * MS_PER_DAY,
  backfillStatus: { status: 'completed' },
  summary: {
    messageCount: 128,
    sessionCount: 16,
    inputTokens: 92400,
    outputTokens: 29400,
    totalTokens: 121800,
    cachedInputTokens: 31200,
    cacheHitRate: 0.338,
    mostActiveDay: { date: '2026-12-20', messageCount: 24 }
  },
  calendar: [
    {
      date: '2026-12-15',
      messageCount: 12,
      inputTokens: 9200,
      outputTokens: 3200,
      totalTokens: 12400,
      cachedInputTokens: 3000,
      level: 1
    },
    {
      date: '2026-12-16',
      messageCount: 18,
      inputTokens: 14600,
      outputTokens: 5200,
      totalTokens: 19800,
      cachedInputTokens: 5100,
      level: 2
    },
    {
      date: '2026-12-17',
      messageCount: 15,
      inputTokens: 11200,
      outputTokens: 4000,
      totalTokens: 15200,
      cachedInputTokens: 4200,
      level: 2
    },
    {
      date: '2026-12-18',
      messageCount: 24,
      inputTokens: 21400,
      outputTokens: 7000,
      totalTokens: 28400,
      cachedInputTokens: 8900,
      level: 4
    },
    {
      date: '2026-12-19',
      messageCount: 20,
      inputTokens: 16800,
      outputTokens: 5300,
      totalTokens: 22100,
      cachedInputTokens: 6000,
      level: 3
    },
    {
      date: '2026-12-20',
      messageCount: 9,
      inputTokens: 7100,
      outputTokens: 2500,
      totalTokens: 9600,
      cachedInputTokens: 2100,
      level: 1
    },
    {
      date: '2026-12-21',
      messageCount: 14,
      inputTokens: 10900,
      outputTokens: 3400,
      totalTokens: 14300,
      cachedInputTokens: 3400,
      level: 2
    }
  ],
  providerBreakdown: [
    {
      id: 'openai',
      label: 'OpenAI',
      messageCount: 84,
      inputTokens: 62000,
      outputTokens: 19800,
      totalTokens: 81800,
      cachedInputTokens: 22000
    },
    {
      id: 'anthropic',
      label: 'Anthropic',
      messageCount: 44,
      inputTokens: 30400,
      outputTokens: 9600,
      totalTokens: 40000,
      cachedInputTokens: 9200
    }
  ],
  modelBreakdown: [
    {
      id: 'gpt-5',
      label: 'GPT-5',
      messageCount: 84,
      inputTokens: 62000,
      outputTokens: 19800,
      totalTokens: 81800,
      cachedInputTokens: 22000
    },
    {
      id: 'claude-sonnet-4-5',
      label: 'Claude Sonnet 4.5',
      messageCount: 44,
      inputTokens: 30400,
      outputTokens: 9600,
      totalTokens: 40000,
      cachedInputTokens: 9200
    }
  ],
  categoryBreakdown: [
    {
      id: 'chat',
      eventCount: 128,
      knownUsageCount: 128,
      unknownUsageCount: 0,
      inputTokens: 92400,
      outputTokens: 29400,
      totalTokens: 121800
    }
  ]
}

function heatmapLevelColor(level: 0 | 1 | 2 | 3 | 4): string {
  switch (level) {
    case 0:
      return 'transparent'
    case 1:
      return token('usage-low-1')
    case 2:
      return token('usage-low-2')
    case 3:
      return token('usage-mid')
    case 4:
      return token('usage-high')
  }
}

function formatCompactTokens(value: number): string {
  if (!Number.isFinite(value) || value <= 0) return '0'
  const abs = Math.abs(value)
  const units = [
    { threshold: 1_000_000_000_000, suffix: 't' },
    { threshold: 1_000_000_000, suffix: 'b' },
    { threshold: 1_000_000, suffix: 'm' },
    { threshold: 1_000, suffix: 'k' }
  ]
  for (const unit of units) {
    if (abs >= unit.threshold) {
      const compact = value / unit.threshold
      const formatted =
        Math.abs(compact) >= 100 ? Math.round(compact).toString() : compact.toFixed(1)
      return `${formatted}${unit.suffix}`
    }
  }
  return Math.round(value).toLocaleString()
}

function formatPercent(ratio: number): string {
  if (!Number.isFinite(ratio) || ratio <= 0) return '0.0%'
  return `${(ratio * 100).toFixed(1)}%`
}

function daysSince(timestampMs: number | null): number | null {
  if (!timestampMs || !Number.isFinite(timestampMs)) return null
  return Math.max(1, Math.floor((Date.now() - timestampMs) / MS_PER_DAY) + 1)
}

function buildCalendarWeeks(days: CalendarDay[]): Array<Array<CalendarDay | null>> {
  if (days.length === 0) return []
  const recent = days.slice(-365)
  const firstDate = new Date(`${recent[0].date}T00:00:00`)
  const leadingBlanks = Number.isNaN(firstDate.getTime()) ? 0 : firstDate.getDay()
  const padded: Array<CalendarDay | null> = [
    ...Array.from({ length: leadingBlanks }, () => null),
    ...recent
  ]
  const weeks: Array<Array<CalendarDay | null>> = []
  for (let i = 0; i < padded.length; i += 7) {
    const slice = padded.slice(i, i + 7)
    while (slice.length < 7) slice.push(null)
    weeks.push(slice)
  }
  return weeks
}

function buildMonthLabels(
  weeks: Array<Array<CalendarDay | null>>,
  localeTag?: string
): Array<{ key: string; label: string; span: number }> {
  const formatter = new Intl.DateTimeFormat(localeTag, { month: 'short' })
  const labels: Array<{ key: string; label: string; span: number }> = []
  let lastMonth = ''

  weeks.forEach((week, weekIndex) => {
    const firstDay = week.find(Boolean)
    if (!firstDay) return
    const parsed = new Date(`${firstDay.date}T00:00:00`)
    if (Number.isNaN(parsed.getTime())) return
    const label = formatter.format(parsed)
    if (label !== lastMonth) {
      labels.push({ key: `${label}-${weekIndex}`, label, span: 1 })
      lastMonth = label
    } else if (labels.length > 0) {
      labels[labels.length - 1].span += 1
    }
  })

  return labels
}

function buildWeekdayLabels(localeTag?: string): string[] {
  const formatter = new Intl.DateTimeFormat(localeTag, { weekday: 'short' })
  return Array.from({ length: 7 }, (_, dayIndex) =>
    dayIndex === 1 || dayIndex === 3 || dayIndex === 5
      ? formatter.format(new Date(2026, 0, dayIndex + 4))
      : ''
  )
}

function formatDayTooltip(day: CalendarDay): string {
  return [
    day.date,
    `${tr('settings.dashboard.summary.inputTokensLabel')}: ${day.inputTokens.toLocaleString()}`,
    `${tr('settings.dashboard.summary.outputTokensLabel')}: ${day.outputTokens.toLocaleString()}`,
    `${tr('settings.dashboard.summary.cachedTokensCachedLabel')}: ${day.cachedInputTokens.toLocaleString()}`
  ].join(' · ')
}

/**
 * Full Usage Dashboard matching `DashboardSettings.vue` + `UsageNostalgiaCard.vue`:
 * nostalgia summary + token breakdown, 365-day contribution heatmap calendar with month/weekday
 * labels and hover inspection, native GPU daily token bar chart, activity category breakdown,
 * and provider/model rankings.
 */
export function DashboardAndDebugPage() {
  const dashboard = signal<DashboardState>(
    offlinePreviewMode() ? FALLBACK_DASHBOARD : EMPTY_DASHBOARD
  )
  const hasLoaded = signal(offlinePreviewMode())
  const loading = signal(false)
  const errorMessage = signal<string | null>(null)
  const hoveredDay = signal<CalendarDay | null>(null)
  const hoveredBarIdx = signal<number | null>(null)
  let hydratedCoreReady = false

  const refresh = async () => {
    if (coreStatus().state !== 'ready') {
      if (!offlinePreviewMode()) {
        errorMessage.set(coreStatus().error || 'Headless Core is not connected.')
      }
      return
    }
    loading.set(true)
    errorMessage.set(null)
    try {
      const dash = await createSessionClient().getUsageDashboard()
      if (dash) {
        dashboard.set({
          recordingStartedAt: dash.recordingStartedAt ?? null,
          backfillStatus: dash.backfillStatus ?? { status: 'completed' },
          summary: dash.summary,
          calendar: (dash.calendar ?? []) as CalendarDay[],
          providerBreakdown: (dash.providerBreakdown ?? []) as BreakdownItem[],
          modelBreakdown: (dash.modelBreakdown ?? []) as BreakdownItem[],
          categoryBreakdown: (dash.categoryBreakdown ?? []) as CategoryItem[]
        })
        hasLoaded.set(true)
      }
    } catch (error) {
      errorMessage.set(
        error instanceof Error ? error.message : tr('settings.dashboard.error.description')
      )
    } finally {
      loading.set(false)
    }
  }

  effect(() => {
    const state = coreStatus().state
    if (state === 'ready' && !hydratedCoreReady) {
      hydratedCoreReady = true
      queueMicrotask(() => void refresh())
    } else if (state === 'failed' && !offlinePreviewMode()) {
      hydratedCoreReady = false
      queueMicrotask(() =>
        errorMessage.set(coreStatus().error || tr('settings.dashboard.error.description'))
      )
    } else if (state !== 'ready') {
      hydratedCoreReady = false
    }
  })

  const coreUnavailable = () =>
    !offlinePreviewMode() && coreStatus().state !== 'ready' && !hasLoaded()

  const summary = () => dashboard().summary
  const hasData = () => summary().messageCount > 0 || dashboard().categoryBreakdown.length > 0
  const daysWithDeepChat = () => daysSince(dashboard().recordingStartedAt)
  const calendarWeeks = () => buildCalendarWeeks(dashboard().calendar)
  const activeLocaleTag = () => {
    const tag = currentLocale()
    return tag && tag !== 'system' ? tag : undefined
  }
  const monthLabels = () => buildMonthLabels(calendarWeeks(), activeLocaleTag())
  const weekdayLabels = () => buildWeekdayLabels(activeLocaleTag())

  const recentDailySeries = () => {
    const all = dashboard().calendar
    const last30 = all.slice(-30)
    const hasRecentNonZero = last30.some((d) => d.totalTokens > 0)
    const source = hasRecentNonZero ? last30 : all.filter((d) => d.totalTokens > 0).slice(-30)
    return source.map((d) => ({
      day: d.date.slice(5),
      fullDate: d.date,
      tokens: d.totalTokens,
      messages: d.messageCount
    }))
  }

  const inputRatio = () => {
    const total = summary().totalTokens
    return total > 0 ? summary().inputTokens / total : 0
  }
  const outputRatio = () => {
    const total = summary().totalTokens
    return total > 0 ? summary().outputTokens / total : 0
  }
  const cachedRatio = () => {
    if (summary().cacheHitRate > 0) return Math.min(1, summary().cacheHitRate)
    const inp = summary().inputTokens
    return inp > 0 ? Math.min(1, summary().cachedInputTokens / inp) : 0
  }

  const maxProviderTokens = () =>
    Math.max(1, ...dashboard().providerBreakdown.map((item) => item.totalTokens))
  const maxModelTokens = () =>
    Math.max(1, ...dashboard().modelBreakdown.map((item) => item.totalTokens))
  const maxCategoryTokens = () =>
    Math.max(1, ...dashboard().categoryBreakdown.map((item) => item.totalTokens))

  const hoveredBarPoint = () => {
    const idx = hoveredBarIdx()
    if (idx === null) return null
    return recentDailySeries()[idx] ?? null
  }

  return (
    <SettingsPageShell
      title={tr('settings.dashboard.title')}
      description={tr('settings.dashboard.description')}
      action={
        <Button
          testID="dashboard-refresh-btn"
          variant="outline"
          size="sm"
          icon="refresh-cw"
          label={tr('settings.dashboard.actions.refresh')}
          loading={loading()}
          onPress={() => void refresh()}
        />
      }
    >
      <If when={dashboard().backfillStatus.status === 'running'}>
        <View
          testID="dashboard-backfill-banner"
          class="rounded-lg border border-info bg-info-bg px-4 py-3 gap-0.5"
        >
          <Text class="text-xs font-semibold text-foreground">
            {tr('settings.dashboard.backfill.runningTitle')}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {tr('settings.dashboard.backfill.runningDescription')}
          </Text>
        </View>
      </If>

      <If when={dashboard().backfillStatus.status === 'failed'}>
        <View class="rounded-lg border border-destructive bg-card px-4 py-3 gap-0.5">
          <Text class="text-xs font-semibold text-destructive">
            {tr('settings.dashboard.backfill.failedTitle')}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {dashboard().backfillStatus.error ||
              tr('settings.dashboard.backfill.failedDescription')}
          </Text>
        </View>
      </If>

      <If when={loading() && !hasLoaded()}>
        <View class="gap-3 py-2">
          <Skeleton width="100%" height={84} class="rounded-xl" />
          <Skeleton width="100%" height={120} class="rounded-xl" />
        </View>
      </If>

      <If when={coreUnavailable() && !loading() && !errorMessage()}>
        <InlineError message={coreStatus().error || tr('settings.dashboard.error.description')} />
      </If>

      <If when={Boolean(errorMessage())}>
        <View class="rounded-lg border border-destructive bg-card px-4 py-3 gap-1">
          <Text class="text-xs font-semibold text-destructive">
            {tr('settings.dashboard.error.title')}
          </Text>
          <Text class="text-xs text-muted-foreground">{errorMessage()}</Text>
        </View>
      </If>

      <If when={!hasData()}>
        <View
          testID="dashboard-empty"
          class="rounded-xl border border-border bg-card p-8 items-center gap-2.5"
        >
          <View class="h-12 w-12 rounded-xl bg-muted items-center justify-center">
            <Icon name="activity" size={22} class="text-muted-foreground" />
          </View>
          <Text class="text-base font-bold text-foreground">
            {tr('settings.dashboard.empty.title')}
          </Text>
          <Text class="text-xs text-muted-foreground text-center">
            {tr('settings.dashboard.empty.description')}
          </Text>
          <Text class="text-xs text-muted-foreground text-center">
            {tr('settings.dashboard.empty.historyNote')}
          </Text>
        </View>
      </If>

      <If when={hasData()}>
        <View
          testID="usage-summary-panel"
          class="rounded-xl border border-border bg-card p-5 flex-row gap-6"
        >
          <View class="flex-1 min-w-0 gap-3">
            <Text class="text-xs font-medium text-muted-foreground">
              {tr('settings.dashboard.summary.nostalgiaLabel')}
            </Text>
            <Text class="text-2xl font-bold text-foreground">
              {daysWithDeepChat() !== null
                ? tr('settings.dashboard.summary.nostalgiaDaysValue', {
                    days: daysWithDeepChat()!.toLocaleString()
                  })
                : tr('settings.dashboard.summary.nostalgiaSessionsValue', {
                    count: summary().sessionCount.toLocaleString()
                  })}
            </Text>
            <View class="gap-1.5">
              <If when={daysWithDeepChat() !== null}>
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.dashboard.summary.nostalgiaDaysDetail', {
                    days: daysWithDeepChat()!.toLocaleString()
                  })}
                </Text>
              </If>
              <Text class="text-xs text-muted-foreground">
                {tr('settings.dashboard.summary.nostalgiaSessionsDetail', {
                  count: summary().sessionCount.toLocaleString()
                })}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {tr('settings.dashboard.summary.nostalgiaMessagesDetail', {
                  count: summary().messageCount.toLocaleString()
                })}
              </Text>
              <If when={Boolean(summary().mostActiveDay.date)}>
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.dashboard.summary.nostalgiaMostActiveDayDetail', {
                    date: summary().mostActiveDay.date ?? '',
                    count: summary().mostActiveDay.messageCount.toLocaleString()
                  })}
                </Text>
              </If>
            </View>
          </View>

          <View class="w-px bg-border" />

          <View testID="summary-card-tokenUsage" class="flex-1 min-w-0 gap-3">
            <Text class="text-xs font-medium text-muted-foreground">
              {tr('settings.dashboard.summary.tokenUsage')}
            </Text>
            <View class="gap-0.5">
              <Text class="text-xs text-muted-foreground">
                {tr('settings.dashboard.summary.totalTokens')}
              </Text>
              <View class="flex-row items-baseline gap-2">
                <Text class="text-2xl font-bold text-foreground">
                  {formatCompactTokens(summary().totalTokens)}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {summary().totalTokens.toLocaleString()}
                </Text>
              </View>
            </View>

            <View class="gap-0.5">
              <View class="flex-row items-center justify-between py-1.5 border-b border-border">
                <View class="flex-row items-center gap-2">
                  <View
                    style={{
                      width: 8,
                      height: 8,
                      borderRadius: 4,
                      backgroundColor: token('chart-1')
                    }}
                  />
                  <Text class="text-xs text-muted-foreground">
                    {tr('settings.dashboard.summary.inputTokensLabel')}
                  </Text>
                </View>
                <View class="flex-row items-center gap-3">
                  <Text class="text-xs font-semibold text-foreground">
                    {formatCompactTokens(summary().inputTokens)}
                  </Text>
                  <Text class="text-xs text-muted-foreground w-12 text-right">
                    {formatPercent(inputRatio())}
                  </Text>
                </View>
              </View>

              <View class="flex-row items-center justify-between py-1.5 border-b border-border">
                <View class="flex-row items-center gap-2">
                  <View
                    style={{
                      width: 8,
                      height: 8,
                      borderRadius: 4,
                      backgroundColor: token('usage-output')
                    }}
                  />
                  <Text class="text-xs text-muted-foreground">
                    {tr('settings.dashboard.summary.outputTokensLabel')}
                  </Text>
                </View>
                <View class="flex-row items-center gap-3">
                  <Text class="text-xs font-semibold text-foreground">
                    {formatCompactTokens(summary().outputTokens)}
                  </Text>
                  <Text class="text-xs text-muted-foreground w-12 text-right">
                    {formatPercent(outputRatio())}
                  </Text>
                </View>
              </View>

              <View class="flex-row items-center justify-between py-1.5">
                <View class="flex-row items-center gap-2">
                  <View
                    style={{
                      width: 8,
                      height: 8,
                      borderRadius: 4,
                      backgroundColor: token('usage-low')
                    }}
                  />
                  <Text class="text-xs text-muted-foreground">
                    {tr('settings.dashboard.summary.cachedTokensCachedLabel')}
                  </Text>
                </View>
                <View class="flex-row items-center gap-3">
                  <Text class="text-xs font-semibold text-foreground">
                    {formatCompactTokens(summary().cachedInputTokens)}
                  </Text>
                  <Text class="text-xs text-muted-foreground w-12 text-right">
                    {formatPercent(cachedRatio())}
                  </Text>
                </View>
              </View>
            </View>
          </View>
        </View>
      </If>

      <SettingsSectionCard
        title={tr('settings.dashboard.calendar.title')}
        description={
          hoveredDay()
            ? formatDayTooltip(hoveredDay()!)
            : tr('settings.dashboard.calendar.description')
        }
        action={
          <View class="flex-row items-center gap-2">
            <Text class="text-xs text-muted-foreground">
              {tr('settings.dashboard.calendar.legend')}
            </Text>
            <View class="flex-row items-center gap-1">
              <View
                class="border border-border"
                style={{
                  width: 11,
                  height: 11,
                  borderRadius: 2,
                  backgroundColor: heatmapLevelColor(0)
                }}
              />
              <View
                class="border border-border"
                style={{
                  width: 11,
                  height: 11,
                  borderRadius: 2,
                  backgroundColor: heatmapLevelColor(1)
                }}
              />
              <View
                class="border border-border"
                style={{
                  width: 11,
                  height: 11,
                  borderRadius: 2,
                  backgroundColor: heatmapLevelColor(2)
                }}
              />
              <View
                class="border border-border"
                style={{
                  width: 11,
                  height: 11,
                  borderRadius: 2,
                  backgroundColor: heatmapLevelColor(3)
                }}
              />
              <View
                class="border border-border"
                style={{
                  width: 11,
                  height: 11,
                  borderRadius: 2,
                  backgroundColor: heatmapLevelColor(4)
                }}
              />
            </View>
          </View>
        }
      >
        <If when={calendarWeeks().length === 0}>
          <Text class="text-xs text-muted-foreground">{tr('settings.dashboard.empty.title')}</Text>
        </If>
        <If when={calendarWeeks().length > 0}>
          <Scroll horizontal class="w-full pb-1">
            <View testID="dashboard-calendar-heatmap" class="gap-1.5">
              <View class="flex-row items-end" style={{ paddingLeft: 32 }}>
                <Each of={monthLabels()}>
                  {(month) => (
                    <View
                      style={{
                        width: month().span * CELL_PITCH
                      }}
                    >
                      <Text class="text-muted-foreground truncate" style={{ fontSize: 10 }}>
                        {month().span >= 2 ? month().label : ''}
                      </Text>
                    </View>
                  )}
                </Each>
              </View>

              <View class="flex-row items-start" style={{ gap: 6 }}>
                <View style={{ width: 26, gap: CELL_GAP }}>
                  <Each of={weekdayLabels()}>
                    {(label) => (
                      <View class="justify-center" style={{ height: CELL_SIZE }}>
                        <Text class="text-muted-foreground" style={{ fontSize: 9 }}>
                          {label()}
                        </Text>
                      </View>
                    )}
                  </Each>
                </View>

                <View class="flex-row" style={{ gap: CELL_GAP }}>
                  <Each of={calendarWeeks()}>
                    {(week) => (
                      <View style={{ gap: CELL_GAP }}>
                        <Each of={week()}>
                          {(day) => (
                            <View
                              class={day() ? 'border border-border' : undefined}
                              style={{
                                width: CELL_SIZE,
                                height: CELL_SIZE,
                                borderRadius: 2,
                                backgroundColor: day()
                                  ? heatmapLevelColor(day()!.level)
                                  : 'transparent'
                              }}
                              onMouseEnter={() => {
                                const d = day()
                                if (d) hoveredDay.set(d)
                              }}
                              onMouseLeave={() => hoveredDay.set(null)}
                            />
                          )}
                        </Each>
                      </View>
                    )}
                  </Each>
                </View>
              </View>
            </View>
          </Scroll>
        </If>
      </SettingsSectionCard>

      <If when={recentDailySeries().length > 0}>
        <SettingsSectionCard
          title={tr('settings.dashboard.summary.totalTokens')}
          description={
            hoveredBarPoint()
              ? tr('settings.dashboard.calendar.tooltip', {
                  date: hoveredBarPoint()!.fullDate,
                  tokens: formatCompactTokens(hoveredBarPoint()!.tokens)
                })
              : tr('settings.dashboard.calendar.description')
          }
        >
          <View style={{ height: 170 }} class="w-full pt-1 pb-4 pl-10 pr-2">
            <Plot
              data={recentDailySeries()}
              xScale={{ type: 'band', paddingInner: 0.28, paddingOuter: 0.1 }}
              y="tokens"
              accessibilityLabel={tr('settings.dashboard.summary.tokenUsage')}
              class="flex-1"
              onHoverChange={(ev) => hoveredBarIdx.set(ev.index)}
            >
              <Grid ticks={4} style={{ stroke: token('border') }} />
              <PlotAxis
                placement="left"
                ticks={4}
                format={(val) => formatCompactTokens(val)}
                labelClass="text-xs text-muted-foreground pr-2"
              />
              <PlotAxis
                placement="bottom"
                ticks={6}
                format={(idx) => recentDailySeries()[Math.round(idx)]?.day ?? ''}
                labelClass="text-xs text-muted-foreground pt-1.5"
              />
              <Bar
                value="tokens"
                cornerRadii={{ topLeft: 3, topRight: 3 }}
                inactiveOpacity={0.45}
                style={{ fill: token('chart-1') }}
              />
            </Plot>
          </View>
        </SettingsSectionCard>
      </If>

      <SettingsSectionCard
        title={tr('settings.dashboard.breakdown.categoryTitle')}
        description={tr('settings.dashboard.breakdown.categoryDescription')}
      >
        <If when={dashboard().categoryBreakdown.length === 0}>
          <View class="rounded-lg border border-border p-4">
            <Text class="text-xs text-muted-foreground">
              {tr('settings.dashboard.breakdown.empty')}
            </Text>
          </View>
        </If>
        <If when={dashboard().categoryBreakdown.length > 0}>
          <View testID="category-breakdown-chart" class="gap-0">
            <Each of={dashboard().categoryBreakdown}>
              {(item) => {
                const pct = () =>
                  item().totalTokens > 0
                    ? Math.max(2, Math.round((item().totalTokens / maxCategoryTokens()) * 100))
                    : 0
                return (
                  <View class="flex-row items-center gap-4 py-2.5 border-b border-border">
                    <View style={{ width: 176 }} class="min-w-0">
                      <Text class="text-sm text-foreground truncate">
                        {item().id === 'compaction'
                          ? tr('settings.dashboard.breakdown.category.compaction')
                          : tr('settings.dashboard.breakdown.category.chat')}
                      </Text>
                      <Text class="text-xs text-muted-foreground truncate">
                        {item().id === 'compaction'
                          ? tr('settings.dashboard.breakdown.compactionEvents', {
                              count: item().eventCount.toLocaleString()
                            })
                          : tr('settings.dashboard.breakdown.chatEvents', {
                              count: item().eventCount.toLocaleString()
                            })}
                        {item().unknownUsageCount > 0
                          ? ` · ${tr('settings.dashboard.breakdown.unknownUsage', {
                              count: item().unknownUsageCount.toLocaleString()
                            })}`
                          : ''}
                      </Text>
                    </View>
                    <View class="flex-1 min-w-0">
                      <View class="h-1.5 w-full rounded-full bg-muted overflow-hidden">
                        <View
                          class="h-full rounded-full"
                          style={{
                            width: `${pct()}%`,
                            backgroundColor: token('usage-low')
                          }}
                        />
                      </View>
                    </View>
                    <Text class="text-xs text-muted-foreground w-16 text-right shrink-0">
                      {item().knownUsageCount > 0
                        ? formatCompactTokens(item().totalTokens)
                        : tr('settings.dashboard.unavailable')}
                    </Text>
                  </View>
                )
              }}
            </Each>
          </View>
        </If>
      </SettingsSectionCard>

      <View class="flex-row gap-4">
        <View class="flex-1 min-w-0">
          <SettingsSectionCard
            title={tr('settings.dashboard.breakdown.providerTitle')}
            description={tr('settings.dashboard.breakdown.providerDescription')}
          >
            <If when={dashboard().providerBreakdown.length === 0}>
              <View class="rounded-lg border border-border p-4">
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.dashboard.breakdown.empty')}
                </Text>
              </View>
            </If>
            <If when={dashboard().providerBreakdown.length > 0}>
              <Scroll style={{ maxHeight: 360 }} class="w-full pr-1">
                <View testID="provider-breakdown-chart" class="gap-0">
                  <Each of={dashboard().providerBreakdown}>
                    {(item) => {
                      const pct = () =>
                        item().totalTokens > 0
                          ? Math.max(
                              2,
                              Math.round((item().totalTokens / maxProviderTokens()) * 100)
                            )
                          : 0
                      return (
                        <View class="flex-row items-center gap-3 py-2.5 border-b border-border">
                          <View style={{ width: 120 }} class="min-w-0">
                            <Text class="text-xs font-medium text-foreground truncate">
                              {item().label || item().id}
                            </Text>
                            <Text class="text-xs text-muted-foreground truncate">
                              {tr('settings.dashboard.breakdown.messages', {
                                count: item().messageCount.toLocaleString()
                              })}
                            </Text>
                          </View>
                          <View class="flex-1 min-w-0">
                            <View class="h-1.5 w-full rounded-full bg-muted overflow-hidden">
                              <View
                                class="h-full rounded-full"
                                style={{
                                  width: `${pct()}%`,
                                  backgroundColor: token('usage-low')
                                }}
                              />
                            </View>
                          </View>
                          <Text class="text-xs text-muted-foreground w-14 text-right shrink-0">
                            {formatCompactTokens(item().totalTokens)}
                          </Text>
                        </View>
                      )
                    }}
                  </Each>
                </View>
              </Scroll>
            </If>
          </SettingsSectionCard>
        </View>

        <View class="flex-1 min-w-0">
          <SettingsSectionCard
            title={tr('settings.dashboard.breakdown.modelTitle')}
            description={tr('settings.dashboard.breakdown.modelDescription')}
          >
            <If when={dashboard().modelBreakdown.length === 0}>
              <View class="rounded-lg border border-border p-4">
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.dashboard.breakdown.empty')}
                </Text>
              </View>
            </If>
            <If when={dashboard().modelBreakdown.length > 0}>
              <Scroll style={{ maxHeight: 360 }} class="w-full pr-1">
                <View testID="model-breakdown-chart" class="gap-0">
                  <Each of={dashboard().modelBreakdown}>
                    {(item) => {
                      const pct = () =>
                        item().totalTokens > 0
                          ? Math.max(2, Math.round((item().totalTokens / maxModelTokens()) * 100))
                          : 0
                      const secondary = () =>
                        item().label && item().label !== item().id
                          ? item().id
                          : tr('settings.dashboard.breakdown.messages', {
                              count: item().messageCount.toLocaleString()
                            })
                      return (
                        <View class="flex-row items-center gap-3 py-2.5 border-b border-border">
                          <View style={{ width: 132 }} class="min-w-0">
                            <Text class="text-xs font-medium text-foreground truncate">
                              {item().label || item().id}
                            </Text>
                            <Text class="text-xs text-muted-foreground truncate">
                              {secondary()}
                            </Text>
                          </View>
                          <View class="flex-1 min-w-0">
                            <View class="h-1.5 w-full rounded-full bg-muted overflow-hidden">
                              <View
                                class="h-full rounded-full"
                                style={{
                                  width: `${pct()}%`,
                                  backgroundColor: token('usage-low')
                                }}
                              />
                            </View>
                          </View>
                          <Text class="text-xs text-muted-foreground w-14 text-right shrink-0">
                            {formatCompactTokens(item().totalTokens)}
                          </Text>
                        </View>
                      )
                    }}
                  </Each>
                </View>
              </Scroll>
            </If>
          </SettingsSectionCard>
        </View>
      </View>
    </SettingsPageShell>
  )
}

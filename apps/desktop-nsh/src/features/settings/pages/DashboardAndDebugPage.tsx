import { signal, Text, View } from 'nsh'
import { Bar, Plot } from 'nsh/base/plot'
import { coreStatus, createDebugClient, createSessionClient } from '../../../api'
import { Badge, Button, pushToast } from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'

interface DailyUsagePoint {
  day: string
  tokens: number
}

const DEFAULT_USAGE: DailyUsagePoint[] = [
  { day: 'Mon', tokens: 12400 },
  { day: 'Tue', tokens: 19800 },
  { day: 'Wed', tokens: 15200 },
  { day: 'Thu', tokens: 28400 },
  { day: 'Fri', tokens: 22100 },
  { day: 'Sat', tokens: 9600 },
  { day: 'Sun', tokens: 14300 }
]

export function DashboardAndDebugPage() {
  const dailyData = signal<DailyUsagePoint[]>(DEFAULT_USAGE)
  const totalSessions = signal(0)
  const totalTokens = signal(121800)

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const dash = await createSessionClient().getUsageDashboard()
      if (dash?.summary) {
        totalSessions.set(dash.summary.sessionCount ?? 0)
        totalTokens.set(dash.summary.totalTokens ?? 0)
      }
      if (Array.isArray(dash?.calendar) && dash.calendar.length > 0) {
        dailyData.set(
          dash.calendar.slice(-7).map((entry) => ({
            day: entry.date.slice(5),
            tokens: entry.totalTokens ?? 0
          }))
        )
      }
    } catch {
      // keep fallback preview chart
    }
  }

  if (coreStatus().state === 'ready') {
    void refresh()
  }

  return (
    <SettingsPageShell
      title="Usage Dashboard & Diagnostics"
      description="Native GPU-rendered usage charts via nsh/base/plot plus developer diagnostics."
      action={
        <Button
          variant="outline"
          size="sm"
          icon="refresh-cw"
          label="Refresh"
          onPress={() => void refresh()}
        />
      }
    >
      <SettingsSectionCard title="Token Usage (Last 7 Days)">
        <View class="flex-row items-center gap-2">
          <Badge label={`Sessions: ${totalSessions()}`} variant="secondary" />
          <Badge label={`Total Tokens: ${totalTokens().toLocaleString()}`} variant="info" />
        </View>
        <View style={{ height: 180 }} class="w-full pt-2">
          <Plot
            data={dailyData()}
            xScale={{ type: 'band', paddingInner: 0.25 }}
            y="tokens"
            accessibilityLabel="Daily token usage"
            class="flex-1"
          >
            <Bar value="tokens" cornerRadii={4} class="fill-primary" />
          </Plot>
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard title="Developer Diagnostics">
        <Text class="text-xs text-muted-foreground">
          Generate synthetic fixtures to test long conversations and UI performance.
        </Text>
        <View class="flex-row gap-2">
          <Button
            variant="outline"
            size="sm"
            icon="sparkles"
            label="Create Mock Session"
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createDebugClient()
                  .createMockChatSession()
                  .then(() => pushToast({ title: 'Mock session created', tone: 'info' }))
              }
            }}
          />
        </View>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}

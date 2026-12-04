import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, ref } from 'vue'
import type { PropType } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import type { UsageDashboardData } from '@shared/types/agent-interface'

HTMLCanvasElement.prototype.getContext = vi.fn(() => ({
  measureText: () => ({ width: 0 }),
  fillText: () => undefined,
  font: ''
})) as typeof HTMLCanvasElement.prototype.getContext

const passthrough = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
  })

const buttonStub = defineComponent({
  name: 'Button',
  emits: ['click'],
  template: '<button @click="$emit(\'click\')"><slot /></button>'
})

const chartCrosshairStub = defineComponent({
  name: 'ChartCrosshair',
  props: {
    template: {
      type: Function as PropType<
        | ((
            datum: unknown,
            x: number | Date,
            data: unknown[],
            leftNearestDatumIndex?: number
          ) => HTMLElement | undefined)
        | undefined
      >,
      default: undefined
    },
    tooltip: {
      type: Object as PropType<Record<string, unknown> | undefined>,
      default: undefined
    },
    hideWhenFarFromPointer: {
      type: Boolean,
      default: false
    },
    data: {
      type: Array as PropType<unknown[]>,
      default: () => []
    },
    x: {
      type: Function as PropType<((point: unknown) => number) | undefined>,
      default: undefined
    },
    y: {
      type: Array as PropType<Array<(point: unknown) => number>>,
      default: () => []
    }
  },
  template: '<div data-testid="chart-crosshair" />'
})

const chartTooltipStub = defineComponent({
  name: 'ChartTooltip',
  props: {
    attributes: {
      type: Object as PropType<Record<string, unknown>>,
      default: () => ({})
    }
  },
  setup(props, { expose }) {
    expose({
      component: {
        attributes: props.attributes
      }
    })

    return {}
  },
  template: '<div data-testid="chart-tooltip" />'
})

const chartTooltipContentStub = defineComponent({
  name: 'ChartTooltipContent',
  props: {
    payload: {
      type: Object as PropType<Record<string, unknown>>,
      default: () => ({})
    },
    x: {
      type: [String, Number, Date] as PropType<string | number | Date | undefined>,
      default: undefined
    },
    labelFormatter: {
      type: Function as PropType<((value: string | number | Date) => string) | undefined>,
      default: undefined
    }
  },
  template: `
    <div data-testid="chart-tooltip-content">
      <div data-testid="chart-tooltip-label">
        {{ labelFormatter && x !== undefined ? labelFormatter(x) : x }}
      </div>
      <div
        v-for="(value, key) in payload"
        :key="String(key)"
        :data-testid="'chart-tooltip-value-' + String(key)"
      >
        {{ String(key) }}:{{ value }}
      </div>
    </div>
  `
})

function buildDashboard(overrides: Partial<UsageDashboardData> = {}): UsageDashboardData {
  return {
    recordingStartedAt: new Date(2026, 2, 1, 12, 0, 0).getTime(),
    backfillStatus: {
      status: 'completed',
      startedAt: new Date(2026, 2, 1, 12, 0, 0).getTime(),
      finishedAt: new Date(2026, 2, 1, 12, 0, 5).getTime(),
      error: null,
      updatedAt: new Date(2026, 2, 1, 12, 0, 5).getTime()
    },
    summary: {
      messageCount: 2,
      sessionCount: 3,
      inputTokens: 800,
      outputTokens: 400,
      totalTokens: 1200,
      cachedInputTokens: 200,
      cacheHitRate: 0.25,
      mostActiveDay: {
        date: '2026-03-09',
        messageCount: 2
      }
    },
    calendar: Array.from({ length: 28 }, (_, index) => ({
      date: `2026-03-${`${index + 1}`.padStart(2, '0')}`,
      messageCount: index % 4 === 0 ? 1 : 0,
      inputTokens: index % 4 === 0 ? 40 : 0,
      outputTokens: index % 4 === 0 ? 20 : 0,
      totalTokens: index % 4 === 0 ? 60 : 0,
      cachedInputTokens: index % 8 === 0 ? 10 : 0,
      level: index % 4 === 0 ? 3 : 0
    })),
    providerBreakdown: [
      {
        id: 'openai',
        label: 'OpenAI',
        messageCount: 2,
        inputTokens: 800,
        outputTokens: 400,
        totalTokens: 1200,
        cachedInputTokens: 200
      }
    ],
    modelBreakdown: [
      {
        id: 'gpt-4o',
        label: 'GPT-4o',
        messageCount: 2,
        inputTokens: 800,
        outputTokens: 400,
        totalTokens: 1200,
        cachedInputTokens: 200
      }
    ],
    categoryBreakdown: [
      {
        id: 'chat',
        eventCount: 2,
        knownUsageCount: 2,
        unknownUsageCount: 0,
        inputTokens: 800,
        outputTokens: 400,
        totalTokens: 1200
      }
    ],
    ...overrides
  }
}

async function setup(
  data: UsageDashboardData,
  options: {
    getUsageDashboard?: ReturnType<typeof vi.fn>
    hideNostalgia?: boolean
  } = {}
) {
  vi.resetModules()
  const getUsageDashboard = options.getUsageDashboard ?? vi.fn().mockResolvedValue(data)

  vi.doMock('@api/SessionClient', () => ({
    createSessionClient: () => ({
      getUsageDashboard
    })
  }))

  vi.doMock('@shadcn/components/ui/chart', () => ({
    ChartContainer: passthrough('ChartContainer'),
    ChartCrosshair: chartCrosshairStub,
    ChartTooltip: chartTooltipStub,
    ChartTooltipContent: chartTooltipContentStub
  }))

  vi.doMock('@unovis/vue', () => ({
    VisSingleContainer: passthrough('VisSingleContainer'),
    VisXYContainer: passthrough('VisXYContainer'),
    VisDonut: passthrough('VisDonut'),
    VisArea: passthrough('VisArea'),
    VisStackedBar: passthrough('VisStackedBar')
  }))

  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      locale: ref('en-US'),
      t: (key: string, params?: Record<string, unknown>) => {
        if (key === 'settings.dashboard.unavailable') return 'N/A'
        if (key === 'settings.dashboard.breakdown.messages') {
          return `${params?.count ?? 0} messages`
        }
        if (key === 'settings.dashboard.breakdown.chatEvents') {
          return `${params?.count ?? 0} messages`
        }
        if (key === 'settings.dashboard.breakdown.compactionEvents') {
          return `${params?.count ?? 0} model calls`
        }
        if (key === 'settings.dashboard.breakdown.unknownUsage') {
          return `${params?.count ?? 0} usage unknown`
        }
        if (key === 'settings.dashboard.breakdown.category.chat') return 'Conversation'
        if (key === 'settings.dashboard.breakdown.category.compaction') {
          return 'Context compaction'
        }
        if (key === 'settings.dashboard.summary.cachedTokensCachedLabel') {
          return 'Cached'
        }
        if (key === 'settings.dashboard.summary.cachedTokensUncachedLabel') {
          return 'Uncached'
        }
        if (key === 'settings.dashboard.summary.inputTokensLabel') {
          return 'Input'
        }
        if (key === 'settings.dashboard.summary.outputTokensLabel') {
          return 'Output'
        }
        if (key === 'settings.dashboard.summary.tokenUsage') {
          return 'Token usage'
        }
        if (key === 'settings.dashboard.summary.nostalgiaLabel') {
          return 'Echoes'
        }
        if (key === 'settings.dashboard.summary.nostalgiaDaysValue') {
          return `${params?.days ?? '0'} days`
        }
        if (key === 'settings.dashboard.summary.nostalgiaSessionsValue') {
          return `${params?.count ?? '0'} sessions`
        }
        if (key === 'settings.dashboard.summary.nostalgiaMessagesValue') {
          return `${params?.count ?? '0'} messages`
        }
        if (key === 'settings.dashboard.summary.nostalgiaDaysDetailLabel') {
          return 'Days together'
        }
        if (key === 'settings.dashboard.summary.nostalgiaDaysDetail') {
          return `You and DeepChat have spent ${params?.days ?? '0'} days together.`
        }
        if (key === 'settings.dashboard.summary.nostalgiaSessionsDetailLabel') {
          return 'Sessions'
        }
        if (key === 'settings.dashboard.summary.nostalgiaSessionsDetail') {
          return `You have shared ${params?.count ?? '0'} sessions together.`
        }
        if (key === 'settings.dashboard.summary.nostalgiaMessagesDetailLabel') {
          return 'Messages'
        }
        if (key === 'settings.dashboard.summary.nostalgiaMessagesDetail') {
          return `You have exchanged ${params?.count ?? '0'} messages.`
        }
        if (key === 'settings.dashboard.summary.nostalgiaMostActiveDayLabel') {
          return 'Most active day'
        }
        if (key === 'settings.dashboard.summary.nostalgiaMostActiveDayDetail') {
          return `${params?.date ?? 'unknown'} was your most active day, with ${params?.count ?? '0'} messages.`
        }
        if (key === 'settings.dashboard.calendar.tooltip') {
          return `${params?.date}: ${params?.tokens}`
        }
        return key
      }
    })
  }))

  const DashboardSettings = (
    await import('../../../src/renderer/settings/components/DashboardSettings.vue')
  ).default

  const wrapper = mount(DashboardSettings, {
    props: {
      hideNostalgia: options.hideNostalgia
    },
    global: {
      stubs: {
        ScrollArea: passthrough('ScrollArea'),
        DcButton: buttonStub,
        Badge: passthrough('Badge'),
        Card: passthrough('Card'),
        CardContent: passthrough('CardContent'),
        CardDescription: passthrough('CardDescription'),
        CardHeader: passthrough('CardHeader'),
        CardTitle: passthrough('CardTitle'),
        Icon: defineComponent({ name: 'Icon', template: '<i />' })
      }
    }
  })

  await flushPromises()

  return {
    wrapper,
    getUsageDashboard
  }
}

let mockedDocumentVisibility: DocumentVisibilityState

describe('DashboardSettings', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    vi.useFakeTimers()
    vi.setSystemTime(new Date(2026, 2, 17, 12, 0, 0))
    mockedDocumentVisibility = 'visible'
    vi.spyOn(document, 'hasFocus').mockReturnValue(true)
    vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => mockedDocumentVisibility)
  })

  afterEach(() => {
    vi.unstubAllEnvs()
    vi.useRealTimers()
  })

  it('pauses while unfocused and preserves the remaining delay after an early focus', async () => {
    const { getUsageDashboard } = await setup(buildDashboard())

    window.dispatchEvent(new Event('blur'))
    await vi.advanceTimersByTimeAsync(30_000)
    expect(getUsageDashboard).toHaveBeenCalledTimes(1)

    window.dispatchEvent(new Event('focus'))
    await flushPromises()
    expect(getUsageDashboard).toHaveBeenCalledTimes(1)

    await vi.advanceTimersByTimeAsync(29_999)
    expect(getUsageDashboard).toHaveBeenCalledTimes(1)

    await vi.advanceTimersByTimeAsync(1)
    expect(getUsageDashboard).toHaveBeenCalledTimes(2)
  })

  it('renders calendar tooltip content with raw values for all series on hover', async () => {
    const { wrapper } = await setup(
      buildDashboard({
        calendar: [
          {
            date: '2026-03-01',
            messageCount: 1,
            inputTokens: 50,
            outputTokens: 20,
            totalTokens: 70,
            cachedInputTokens: 10,
            level: 1
          },
          {
            date: '2026-03-02',
            messageCount: 1,
            inputTokens: 25,
            outputTokens: 5,
            totalTokens: 30,
            cachedInputTokens: 4,
            level: 1
          }
        ]
      })
    )

    const cells = wrapper.findAll('[data-testid="calendar-cell"].opacity-100')
    expect(cells[cells.length - 1].attributes('role')).toBe('img')
    expect(cells[cells.length - 1].attributes('aria-label')).toContain('Mar 2, 2026')
    expect(cells[cells.length - 1].attributes('aria-label')).toContain('25')
    expect(cells[cells.length - 1].attributes('aria-label')).toContain('5')
    expect(cells[cells.length - 1].attributes('aria-label')).toContain('4')
    await cells[cells.length - 1].trigger('mouseenter', { clientX: 40, clientY: 40 })

    const tooltip = document.body.querySelector('[data-testid="calendar-tooltip"]')
    expect(tooltip).not.toBeNull()
    expect(tooltip?.textContent).toContain('Mar 2, 2026')
    expect(tooltip?.textContent).toContain('input:25')
    expect(tooltip?.textContent).toContain('output:5')
    expect(tooltip?.textContent).toContain('cached:4')
    expect(tooltip?.textContent).not.toContain('$0.0007')
    expect(tooltip?.textContent).not.toContain('input:50')
  })
})

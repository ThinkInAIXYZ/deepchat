<template>
  <div data-testid="plugins-hub-page" class="flex h-full min-h-0 w-full flex-col bg-background">
    <div class="shrink-0 border-b border-border bg-card px-5 py-3">
      <div class="flex min-w-0 items-center justify-between gap-3">
        <nav
          class="flex min-w-0 items-center gap-0.5 overflow-x-auto rounded-lg bg-muted p-0.5"
          :aria-label="t('routes.plugins')"
        >
          <RouterLink
            v-for="tab in tabs"
            :key="tab.name"
            :to="{ name: tab.name }"
            class="inline-flex h-8 shrink-0 items-center gap-2 rounded-md px-3 text-sm font-medium transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
            :class="
              activeTab === tab.key
                ? 'bg-card text-foreground shadow-xs'
                : 'text-muted-foreground hover:bg-accent hover:text-foreground'
            "
          >
            <Icon :icon="tab.icon" class="size-4" />
            <span>{{ t(tab.titleKey) }}</span>
          </RouterLink>
        </nav>
      </div>
      <p
        v-if="scopeBannerText"
        data-testid="plugins-hub-scope-banner"
        class="mt-2 text-xs leading-5 text-muted-foreground"
      >
        {{ scopeBannerText }}
      </p>
    </div>

    <div
      v-if="!isAcpUnavailable"
      ref="routeContent"
      role="region"
      :aria-label="t(String(route.meta.titleKey || 'routes.plugins'))"
      tabindex="-1"
      class="min-h-0 flex-1"
    >
      <RouterView />
    </div>

    <section
      v-else
      data-testid="plugins-acp-unavailable"
      role="status"
      class="flex min-h-0 flex-1 items-center justify-center px-6 py-12"
    >
      <div class="flex max-w-md flex-col items-center text-center">
        <div
          class="flex size-12 items-center justify-center rounded-xl border border-border bg-muted/40"
        >
          <Icon icon="lucide:unplug" class="size-6 text-muted-foreground" aria-hidden="true" />
        </div>
        <h1 class="mt-4 text-xl font-semibold tracking-normal">
          {{ t('settings.pluginsHub.acpUnavailableTitle') }}
        </h1>
        <p class="mt-2 text-sm leading-6 text-muted-foreground">
          {{ t('settings.pluginsHub.acpUnavailableDescription') }}
        </p>
      </div>
    </section>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import { RouterLink, RouterView, useRoute } from 'vue-router'
import { useI18n } from 'vue-i18n'
import { Icon } from '@iconify/vue'
import { useAgentStore } from '@/stores/ui/agent'

const { t } = useI18n()
const route = useRoute()
const agentStore = useAgentStore()
const routeContent = ref<HTMLElement | null>(null)
watch(
  () => route.fullPath,
  async () => {
    await nextTick()
    routeContent.value?.focus({ preventScroll: true })
  },
  { immediate: true }
)

const tabs = [
  {
    key: 'plugins',
    name: 'plugins',
    titleKey: 'routes.plugins',
    icon: 'lucide:puzzle'
  },
  {
    key: 'skills',
    name: 'plugins-skills',
    titleKey: 'routes.plugins-skills',
    icon: 'lucide:wand-sparkles'
  },
  {
    key: 'mcp',
    name: 'plugins-mcp',
    titleKey: 'routes.settings-mcp',
    icon: 'lucide:server'
  }
] as const

const activeTab = computed(() => {
  const routeName = String(route.name ?? '')
  if (routeName.includes('skills')) {
    return 'skills'
  }
  if (routeName.includes('mcp')) {
    return 'mcp'
  }
  return 'plugins'
})

const selectedAgentName = computed(() => {
  const agent = agentStore.selectedAgent
  return agent?.name?.trim() || t('settings.pluginsHub.currentAgentFallback')
})

const scopeBannerText = computed(() => {
  if (activeTab.value === 'plugins') {
    return t('settings.pluginsHub.scopeGlobalPlugins')
  }
  if (activeTab.value === 'skills') {
    return ''
  }
  return t('settings.pluginsHub.scopeCurrentAgent', { agent: selectedAgentName.value })
})

const isAcpAgent = computed(() => {
  const agent = agentStore.selectedAgent
  return Boolean(agent && (agent.agentType ?? agent.type) === 'acp')
})

const isAcpUnavailable = computed(() => isAcpAgent.value && activeTab.value === 'mcp')
</script>

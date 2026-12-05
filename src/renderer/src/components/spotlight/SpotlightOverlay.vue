<template>
  <DialogRoot :open="spotlightStore.open" @update:open="!$event && spotlightStore.closeSpotlight()">
    <DialogPortal>
      <Transition name="dc-spotlight">
        <DialogOverlay v-if="spotlightStore.open" as-child>
          <div
            class="spotlight-overlay window-no-drag-region fixed inset-0 z-[var(--dc-z-spotlight)] flex items-start justify-center bg-black/25 px-4 pt-[min(16vh,8rem)] pb-4"
            @mousedown.self="spotlightStore.closeSpotlight()"
          >
            <DialogContent
              as-child
              @open-auto-focus.prevent="focusInput"
              @close-auto-focus.prevent="restoreFocus"
            >
              <div
                class="spotlight-panel window-no-drag-region flex max-h-full w-full max-w-3xl flex-col overflow-hidden rounded-[10px] border border-border bg-popover text-popover-foreground shadow-[var(--dc-panel-shadow)]"
              >
                <DialogTitle class="sr-only">{{ t('chat.spotlight.placeholder') }}</DialogTitle>
                <div
                  class="flex shrink-0 items-center gap-3 border-b border-border px-4 py-2 focus-within:border-ring"
                >
                  <Icon icon="lucide:search" class="h-4 w-4 shrink-0 text-muted-foreground" />
                  <input
                    ref="inputRef"
                    role="combobox"
                    aria-expanded="true"
                    aria-autocomplete="list"
                    :aria-label="t('chat.spotlight.placeholder')"
                    :aria-controls="resultsId"
                    :aria-activedescendant="activeOptionId"
                    :value="spotlightStore.query"
                    class="h-9 w-full bg-transparent text-sm text-foreground outline-none placeholder:text-muted-foreground"
                    :placeholder="t('chat.spotlight.placeholder')"
                    @input="spotlightStore.setQuery(($event.target as HTMLInputElement).value)"
                    @compositionstart="isComposing = true"
                    @compositionend="isComposing = false"
                    @keydown="handleKeydown"
                  />
                  <DialogClose as-child>
                    <button
                      type="button"
                      class="grid size-8 shrink-0 place-items-center rounded-md text-muted-foreground hover:bg-accent hover:text-accent-foreground focus-visible:outline-2 focus-visible:outline-ring"
                      :aria-label="t('common.close')"
                    >
                      <Icon icon="lucide:x" class="h-4 w-4" />
                    </button>
                  </DialogClose>
                </div>

                <div
                  ref="resultsContainerRef"
                  class="dc-overscroll-contain min-h-0 h-[clamp(12rem,50vh,28rem)] overflow-y-auto p-2"
                >
                  <div :id="resultsId" role="listbox" :aria-label="t('chat.spotlight.placeholder')">
                    <template v-if="spotlightStore.results.length > 0">
                      <button
                        v-for="(item, index) in spotlightStore.results"
                        :key="item.id"
                        :id="optionId(index)"
                        role="option"
                        tabindex="-1"
                        :aria-selected="index === spotlightStore.activeIndex"
                        v-memo="[item, index === spotlightStore.activeIndex, spotlightStore.query]"
                        type="button"
                        class="flex w-full items-center gap-3 rounded-md px-3 py-2 text-start"
                        :class="
                          index === spotlightStore.activeIndex
                            ? 'bg-accent text-accent-foreground'
                            : 'text-foreground/90'
                        "
                        :data-spotlight-active="
                          index === spotlightStore.activeIndex ? 'true' : undefined
                        "
                        @mouseenter="handleItemMouseEnter(item)"
                        @mousedown="handleItemMouseDown($event, item)"
                        @click="handleItemClick(item)"
                      >
                        <span class="flex size-6 shrink-0 items-center justify-center">
                          <Icon :icon="item.icon" class="h-4 w-4 text-muted-foreground" />
                        </span>

                        <span class="min-w-0 flex-1">
                          <span class="flex items-center gap-2">
                            <span class="truncate text-sm font-medium">
                              <template
                                v-for="(segment, segmentIndex) in highlightSegments(
                                  resolveItemTitle(item)
                                )"
                                :key="`${item.id}-title-${segmentIndex}`"
                              >
                                <mark
                                  v-if="segment.match"
                                  class="rounded bg-primary/15 px-0.5 text-inherit"
                                >
                                  {{ segment.text }}
                                </mark>
                                <template v-else>{{ segment.text }}</template>
                              </template>
                            </span>
                            <span class="shrink-0 text-[11px] text-muted-foreground">
                              {{ t(`chat.spotlight.kind.${item.kind}`) }}
                            </span>
                          </span>

                          <span
                            v-if="item.subtitle"
                            class="mt-0.5 block truncate text-xs text-muted-foreground"
                          >
                            {{ item.subtitle }}
                          </span>
                          <span
                            v-if="item.snippet"
                            class="mt-1 block line-clamp-2 text-xs text-muted-foreground"
                          >
                            {{ item.snippet }}
                          </span>
                        </span>
                      </button>
                    </template>
                  </div>

                  <div
                    v-if="spotlightStore.results.length === 0"
                    role="status"
                    class="flex flex-col items-center justify-center gap-2 px-6 py-12 text-center text-muted-foreground"
                  >
                    <Spinner v-if="spotlightStore.loading" class="size-5" />
                    <Icon v-else icon="lucide:search-x" class="size-5" />
                    <p class="text-sm font-medium">
                      {{
                        spotlightStore.loading
                          ? t('chat.spotlight.searching')
                          : t('chat.spotlight.emptyTitle')
                      }}
                    </p>
                    <p v-if="!spotlightStore.loading" class="text-xs">
                      {{ t('chat.spotlight.emptyDescription') }}
                    </p>
                  </div>
                </div>

                <DialogDescription
                  class="shrink-0 border-t border-border px-4 py-2 text-xs text-muted-foreground"
                >
                  {{ t('chat.spotlight.hints') }}
                </DialogDescription>
              </div>
            </DialogContent>
          </div>
        </DialogOverlay>
      </Transition>
    </DialogPortal>
  </DialogRoot>
</template>

<script setup lang="ts">
import { Icon } from '@iconify/vue'
import { Spinner } from '@shadcn/components/ui/spinner'
import { computed, nextTick, onBeforeUnmount, ref, useId, watch } from 'vue'
import {
  DialogRoot,
  DialogPortal,
  DialogOverlay,
  DialogContent,
  DialogDescription,
  DialogTitle,
  DialogClose
} from 'reka-ui'
import { useI18n } from 'vue-i18n'
import { useSpotlightStore, type SpotlightItem } from '@/stores/ui/spotlight'

const spotlightStore = useSpotlightStore()
const { t } = useI18n()
const resultsId = useId()
const optionId = (index: number) => `${resultsId}-option-${index}`
const activeOptionId = computed(() =>
  spotlightStore.results[spotlightStore.activeIndex]
    ? optionId(spotlightStore.activeIndex)
    : undefined
)
let returnFocus: HTMLElement | null = null
const restoreFocus = () => {
  if (returnFocus?.isConnected) returnFocus.focus({ preventScroll: true })
  returnFocus = null
}
const inputRef = ref<HTMLInputElement | null>(null)
const isComposing = ref(false)
const resultsContainerRef = ref<HTMLElement | null>(null)
const pointerActivatedItemId = ref<string | null>(null)
let activeChangeSource: 'keyboard' | 'mouse' = 'keyboard'
let mouseEnterRaf = 0
let pendingMouseEnterId: string | number | null = null

const focusInput = () => {
  nextTick(() => {
    inputRef.value?.focus()
    inputRef.value?.select()
  })
}

const resolveItemTitle = (item: SpotlightItem): string => {
  if (item.title) {
    return item.title
  }

  if (item.titleKey) {
    return t(item.titleKey)
  }

  return ''
}

const highlightSegments = (value: string) => {
  const query = spotlightStore.query.trim()
  if (!query) {
    return [{ text: value, match: false }]
  }

  const lowerValue = value.toLowerCase()
  const lowerQuery = query.toLowerCase()
  const segments: Array<{ text: string; match: boolean }> = []
  let searchIndex = 0
  let matchIndex = lowerValue.indexOf(lowerQuery)

  while (matchIndex !== -1) {
    if (matchIndex > searchIndex) {
      segments.push({
        text: value.slice(searchIndex, matchIndex),
        match: false
      })
    }

    segments.push({
      text: value.slice(matchIndex, matchIndex + query.length),
      match: true
    })

    searchIndex = matchIndex + query.length
    matchIndex = lowerValue.indexOf(lowerQuery, searchIndex)
  }

  if (searchIndex < value.length) {
    segments.push({
      text: value.slice(searchIndex),
      match: false
    })
  }

  return segments.length > 0 ? segments : [{ text: value, match: false }]
}

const handleKeydown = (event: KeyboardEvent) => {
  if (isComposing.value || event.isComposing || event.keyCode === 229) {
    event.stopPropagation()
    return
  }

  if (event.key === 'Escape') {
    event.preventDefault()
    spotlightStore.closeSpotlight()
    return
  }

  if (event.key === 'ArrowDown') {
    event.preventDefault()
    activeChangeSource = 'keyboard'
    spotlightStore.moveActiveItem(1)
    return
  }

  if (event.key === 'ArrowUp') {
    event.preventDefault()
    activeChangeSource = 'keyboard'
    spotlightStore.moveActiveItem(-1)
    return
  }

  if (event.key === 'Home') {
    event.preventDefault()
    activeChangeSource = 'keyboard'
    spotlightStore.setActiveItem(0)
    return
  }

  if (event.key === 'End') {
    event.preventDefault()
    activeChangeSource = 'keyboard'
    spotlightStore.setActiveItem(spotlightStore.results.length - 1)
    return
  }

  if (event.key === 'Enter') {
    event.preventDefault()
    void spotlightStore.executeActiveItem()
  }
}

const handleItemMouseEnter = (item: SpotlightItem) => {
  const currentIndex = spotlightStore.results.findIndex((r) => r.id === item.id)
  if (currentIndex === -1 || spotlightStore.activeIndex === currentIndex) {
    return
  }
  pendingMouseEnterId = item.id
  if (mouseEnterRaf !== 0) {
    return
  }
  mouseEnterRaf = window.requestAnimationFrame(() => {
    mouseEnterRaf = 0
    const targetId = pendingMouseEnterId
    pendingMouseEnterId = null
    if (targetId === null) {
      return
    }
    const foundItem = spotlightStore.results.find((r) => r.id === targetId)
    if (!foundItem) {
      return
    }
    const targetIndex = spotlightStore.results.findIndex((r) => r.id === targetId)
    if (targetIndex < 0 || spotlightStore.activeIndex === targetIndex) {
      return
    }
    activeChangeSource = 'mouse'
    spotlightStore.setActiveItem(targetIndex)
  })
}

const handleItemMouseDown = (event: MouseEvent, item: SpotlightItem) => {
  if (event.button !== 0) {
    return
  }

  event.preventDefault()
  pointerActivatedItemId.value = item.id
  void spotlightStore.executeItem(item)
  window.setTimeout(() => {
    if (pointerActivatedItemId.value === item.id) {
      pointerActivatedItemId.value = null
    }
  }, 0)
}

const handleItemClick = (item: SpotlightItem) => {
  if (pointerActivatedItemId.value === item.id) {
    pointerActivatedItemId.value = null
    return
  }

  void spotlightStore.executeItem(item)
}

watch(
  () => [spotlightStore.open, spotlightStore.activationKey] as const,
  ([isOpen], previous) => {
    if (isOpen) {
      if (!previous?.[0]) returnFocus = document.activeElement as HTMLElement | null
      focusInput()
    }
  },
  { immediate: true }
)

onBeforeUnmount(() => {
  if (mouseEnterRaf) window.cancelAnimationFrame(mouseEnterRaf)
})

watch(
  () => [spotlightStore.open, spotlightStore.activeIndex, spotlightStore.results.length] as const,
  ([isOpen, activeIndex, resultsLength]) => {
    if (!isOpen || activeIndex < 0 || activeIndex >= resultsLength) {
      return
    }

    if (activeChangeSource === 'mouse') {
      return
    }

    nextTick(() => {
      resultsContainerRef.value
        ?.querySelector<HTMLElement>('[data-spotlight-active="true"]')
        ?.scrollIntoView({
          block: 'nearest'
        })
    })
  }
)
</script>

<style scoped>
.window-no-drag-region {
  -webkit-app-region: no-drag;
}

button,
input {
  -webkit-app-region: no-drag;
}

.dc-spotlight-enter-active .spotlight-panel,
.dc-spotlight-leave-active .spotlight-panel {
  isolation: isolate;
  position: relative;
}
</style>

<template>
  <div class="flex flex-col gap-3">
    <div class="flex flex-wrap items-center justify-between gap-3">
      <span
        class="flex min-w-0 flex-1 items-center gap-3 text-sm font-medium leading-5"
        :dir="languageStore.dir"
      >
        <Icon icon="lucide:type" class="size-4 shrink-0 text-muted-foreground" />
        <span class="truncate">{{ t('settings.display.fontTitle') }}</span>
      </span>
      <DcButton
        variant="outline"
        size="sm"
        class="h-7 shrink-0 px-2.5 text-xs"
        :disabled="isResetting || (!uiSettingsStore.fontFamily && !uiSettingsStore.codeFontFamily)"
        @click="handleReset"
      >
        <Icon icon="lucide:rotate-ccw" class="size-3.5 text-muted-foreground" />
        {{ t('settings.display.fontReset') }}
      </DcButton>
    </div>

    <div class="flex items-center gap-2 text-xs text-muted-foreground sm:pl-7">
      <Spinner v-if="uiSettingsStore.isLoadingFonts" class="size-3" />
      <span>
        {{
          uiSettingsStore.isLoadingFonts
            ? t('settings.display.fontSystemLoading')
            : t('settings.display.fontUsageHint')
        }}
      </span>
    </div>

    <div class="flex flex-col gap-3.5 sm:pl-7">
      <div class="flex flex-col gap-2 md:flex-row md:items-center md:justify-between md:gap-4">
        <div class="min-w-0 flex-1">
          <div class="text-sm font-medium leading-5 text-foreground">
            {{ t('settings.display.fontFamily') }}
          </div>
          <p
            class="mt-0.5 text-xs leading-5 text-muted-foreground"
            :style="{ fontFamily: textPreviewFont }"
          >
            {{ t('settings.display.fontFamilyDesc') }}
          </p>
        </div>
        <div class="w-full shrink-0 md:w-56">
          <Popover v-model:open="textPopoverOpen">
            <PopoverTrigger as-child>
              <DcButton
                variant="outline"
                class="h-8 w-full justify-between text-sm font-normal"
                :aria-label="`${t('settings.display.fontFamily')}: ${textFontLabel}`"
                :style="{ fontFamily: textPreviewFont }"
              >
                <span class="truncate">{{ textFontLabel }}</span>
                <Icon icon="lucide:chevrons-up-down" class="size-4 text-muted-foreground/70" />
              </DcButton>
            </PopoverTrigger>
            <PopoverContent class="w-[320px] p-0" align="start">
              <div class="p-2" :style="{ fontFamily: PREVIEW_FALLBACK }">
                <div class="flex items-center gap-2 mb-2">
                  <Icon icon="lucide:search" class="h-4 w-4 text-muted-foreground" />
                  <Input
                    v-model="textQuery"
                    :aria-label="t('settings.display.fontSearchPlaceholder')"
                    :placeholder="t('settings.display.fontSearchPlaceholder')"
                    class="h-8"
                    :style="{ fontFamily: PREVIEW_FALLBACK }"
                  />
                </div>
                <ScrollArea class="h-64">
                  <div class="flex flex-col">
                    <button
                      type="button"
                      class="flex w-full items-center justify-between rounded-md px-2 py-1.5 text-sm hover:bg-muted text-left transition"
                      :class="{
                        'border border-primary/60 bg-primary/5': uiSettingsStore.fontFamily === ''
                      }"
                      :style="{ fontFamily: PREVIEW_FALLBACK }"
                      :aria-pressed="uiSettingsStore.fontFamily === ''"
                      @click="selectTextFont('')"
                    >
                      <span class="truncate">{{ defaultLabel }}</span>
                      <Icon
                        v-if="uiSettingsStore.fontFamily === ''"
                        icon="lucide:check"
                        class="h-4 w-4 text-primary"
                      />
                    </button>
                    <button
                      v-for="font in filteredTextFonts"
                      :key="'text-' + font"
                      type="button"
                      class="flex w-full items-center justify-between rounded-md px-2 py-1.5 text-sm hover:bg-muted text-left transition"
                      :class="{
                        'border border-primary/60 bg-primary/5': uiSettingsStore.fontFamily === font
                      }"
                      :style="{ fontFamily: buildFontPreview(font) }"
                      :aria-pressed="uiSettingsStore.fontFamily === font"
                      @click="selectTextFont(font)"
                    >
                      <span class="truncate">{{ font }}</span>
                      <Icon
                        v-if="uiSettingsStore.fontFamily === font"
                        icon="lucide:check"
                        class="h-4 w-4 text-primary"
                      />
                    </button>
                    <p
                      v-if="!filteredTextFonts.length"
                      class="px-2 py-3 text-center text-xs text-muted-foreground"
                    >
                      {{ t('settings.display.fontSearchEmpty') }}
                    </p>
                  </div>
                </ScrollArea>
              </div>
            </PopoverContent>
          </Popover>
        </div>
      </div>

      <div class="flex flex-col gap-2 md:flex-row md:items-center md:justify-between md:gap-4">
        <div class="min-w-0 flex-1">
          <div class="text-sm font-medium leading-5 text-foreground">
            {{ t('settings.display.codeFontFamily') }}
          </div>
          <p
            class="mt-0.5 text-xs leading-5 text-muted-foreground"
            :style="{ fontFamily: codePreviewFont }"
          >
            {{ t('settings.display.codeFontFamilyDesc') }}
          </p>
        </div>
        <div class="w-full shrink-0 md:w-56">
          <Popover v-model:open="codePopoverOpen">
            <PopoverTrigger as-child>
              <DcButton
                variant="outline"
                class="h-8 w-full justify-between text-sm font-normal"
                :aria-label="`${t('settings.display.codeFontFamily')}: ${codeFontLabel}`"
                :style="{ fontFamily: codePreviewFont }"
              >
                <span class="truncate">{{ codeFontLabel }}</span>
                <Icon icon="lucide:chevrons-up-down" class="size-4 text-muted-foreground/70" />
              </DcButton>
            </PopoverTrigger>
            <PopoverContent class="w-[320px] p-0" align="start">
              <div class="p-2" :style="{ fontFamily: PREVIEW_FALLBACK }">
                <div class="flex items-center gap-2 mb-2">
                  <Icon icon="lucide:search" class="h-4 w-4 text-muted-foreground" />
                  <Input
                    v-model="codeQuery"
                    :aria-label="t('settings.display.fontSearchPlaceholder')"
                    :placeholder="t('settings.display.fontSearchPlaceholder')"
                    class="h-8"
                    :style="{ fontFamily: PREVIEW_FALLBACK }"
                  />
                </div>
                <ScrollArea class="h-64">
                  <div class="flex flex-col">
                    <button
                      type="button"
                      class="flex w-full items-center justify-between rounded-md px-2 py-1.5 text-sm hover:bg-muted text-left transition"
                      :class="{
                        'border border-primary/60 bg-primary/5':
                          uiSettingsStore.codeFontFamily === ''
                      }"
                      :style="{ fontFamily: PREVIEW_FALLBACK }"
                      :aria-pressed="uiSettingsStore.codeFontFamily === ''"
                      @click="selectCodeFont('')"
                    >
                      <span class="truncate">{{ defaultLabel }}</span>
                      <Icon
                        v-if="uiSettingsStore.codeFontFamily === ''"
                        icon="lucide:check"
                        class="h-4 w-4 text-primary"
                      />
                    </button>
                    <button
                      v-for="font in filteredCodeFonts"
                      :key="'code-' + font"
                      type="button"
                      class="flex w-full items-center justify-between rounded-md px-2 py-1.5 text-sm hover:bg-muted text-left transition"
                      :class="{
                        'border border-primary/60 bg-primary/5':
                          uiSettingsStore.codeFontFamily === font
                      }"
                      :style="{ fontFamily: buildFontPreview(font) }"
                      :aria-pressed="uiSettingsStore.codeFontFamily === font"
                      @click="selectCodeFont(font)"
                    >
                      <span class="truncate">{{ font }}</span>
                      <Icon
                        v-if="uiSettingsStore.codeFontFamily === font"
                        icon="lucide:check"
                        class="h-4 w-4 text-primary"
                      />
                    </button>
                    <p
                      v-if="!filteredCodeFonts.length"
                      class="px-2 py-3 text-center text-xs text-muted-foreground"
                    >
                      {{ t('settings.display.fontSearchEmpty') }}
                    </p>
                  </div>
                </ScrollArea>
              </div>
            </PopoverContent>
          </Popover>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { Icon } from '@iconify/vue'
import { DcButton } from '@dc-ui/components/button'
import { Input } from '@shadcn/components/ui/input'
import { Popover, PopoverContent, PopoverTrigger } from '@shadcn/components/ui/popover'
import { ScrollArea } from '@shadcn/components/ui/scroll-area'
import { Spinner } from '@shadcn/components/ui/spinner'
import { computed, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useUiSettingsStore } from '@/stores/uiSettingsStore'
import { useLanguageStore } from '@/stores/language'

const { t } = useI18n()
const uiSettingsStore = useUiSettingsStore()
const languageStore = useLanguageStore()

const textPopoverOpen = ref(false)
const codePopoverOpen = ref(false)
const textQuery = ref('')
const codeQuery = ref('')
const isResetting = ref(false)

const fallbackFonts = [
  'Geist',
  'Inter',
  'SF Pro Text',
  'SF Pro Display',
  'Helvetica Neue',
  'Helvetica',
  'Arial',
  'Segoe UI',
  'Roboto',
  'Noto Sans',
  'JetBrains Mono',
  'Fira Code',
  'Menlo',
  'Monaco',
  'Consolas',
  'Courier New'
]

const availableFonts = computed(() =>
  [...(uiSettingsStore.systemFonts.length > 0 ? uiSettingsStore.systemFonts : fallbackFonts)].sort(
    (a, b) => a.localeCompare(b)
  )
)

const filteredTextFonts = computed(() =>
  availableFonts.value.filter((font) =>
    font.toLowerCase().includes((textQuery.value || '').toLowerCase())
  )
)

const filteredCodeFonts = computed(() =>
  availableFonts.value.filter((font) =>
    font.toLowerCase().includes((codeQuery.value || '').toLowerCase())
  )
)

const defaultLabel = computed(() => t('settings.display.fontDefaultLabel'))
const textFontLabel = computed(() => uiSettingsStore.fontFamily || defaultLabel.value)
const codeFontLabel = computed(() => uiSettingsStore.codeFontFamily || defaultLabel.value)

const textPreviewFont = computed(() => uiSettingsStore.formattedFontFamily)
const codePreviewFont = computed(() => uiSettingsStore.formattedCodeFontFamily)

const PREVIEW_FALLBACK = 'ui-sans-serif, system-ui, sans-serif'

const buildFontPreview = (font: string) => {
  const normalized = (font || '').trim()
  if (!normalized) return PREVIEW_FALLBACK
  const wrapped =
    /\s/.test(normalized) && !normalized.includes(',') ? `"${normalized}"` : normalized
  return `${wrapped}, ${PREVIEW_FALLBACK}`
}

const selectTextFont = async (font: string) => {
  await uiSettingsStore.setFontFamily(font)
  textPopoverOpen.value = false
}

const selectCodeFont = async (font: string) => {
  await uiSettingsStore.setCodeFontFamily(font)
  codePopoverOpen.value = false
}

const handleReset = async () => {
  isResetting.value = true
  try {
    await uiSettingsStore.resetFontSettings()
  } finally {
    isResetting.value = false
  }
}

onMounted(() => {
  void uiSettingsStore.fetchSystemFonts()
})
</script>

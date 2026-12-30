<template>
  <div class="flex flex-col items-start gap-3">
    <div v-if="userCode" class="w-full rounded-md border bg-muted/40 px-3 py-2">
      <div data-testid="trace-engine-code" class="font-mono text-sm font-semibold tracking-wider">
        {{ userCode }}
      </div>
      <p class="mt-1 text-xs leading-5 text-muted-foreground">
        {{ t('settings.provider.traceEngineApprove') }}
      </p>
    </div>
    <DcInlineError v-if="error" :error="error" data-testid="trace-engine-error" />
    <div class="flex flex-wrap gap-2">
      <DcButton
        data-testid="trace-engine-connect-button"
        variant="default"
        size="sm"
        :disabled="isConnecting"
        @click="connect"
      >
        <Spinner v-if="isConnecting" class="size-4" data-icon="inline-start" />
        <Icon v-else icon="lucide:link" class="size-4" data-icon="inline-start" />
        {{ t('settings.provider.traceEngineConnect') }}
      </DcButton>
      <DcButton
        v-if="isConnecting"
        data-testid="trace-engine-cancel-button"
        variant="outline"
        size="sm"
        @click="cancel"
      >
        {{ t('common.cancel') }}
      </DcButton>
    </div>
  </div>
</template>

<script setup lang="ts">
import { onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { DcButton } from '@dc-ui/components/button'
import { DcInlineError } from '@dc-ui/components/inline-error'
import { Spinner } from '@shadcn/components/ui/spinner'
import { Icon } from '@iconify/vue'
import { createOAuthClient } from '@api/OAuthClient'
import type { LLM_PROVIDER } from '@shared/types/provider'

const { t } = useI18n()
const props = defineProps<{ provider: LLM_PROVIDER }>()
const emit = defineEmits<{
  'auth-success': []
  'auth-error': [error: string]
}>()

const oauthClient = createOAuthClient()
const isConnecting = ref(false)
const userCode = ref('')
const error = ref('')
let cancelled = false

const connect = async () => {
  isConnecting.value = true
  error.value = ''
  cancelled = false
  try {
    const code = await oauthClient.beginTraceEngineConnect()
    if (cancelled) return
    userCode.value = code
    const connected = await oauthClient.finishTraceEngineConnect(props.provider.id)
    if (connected && !cancelled) emit('auth-success')
  } catch (cause) {
    if (cancelled) return
    error.value = cause instanceof Error ? cause.message : String(cause)
    emit('auth-error', error.value)
  } finally {
    isConnecting.value = false
    userCode.value = ''
  }
}

const cancel = () => {
  cancelled = true
  return oauthClient.cancelTraceEngineConnect()
}

onUnmounted(() => {
  if (isConnecting.value) void cancel()
})
</script>

<template>
  <div class="flex flex-col items-start gap-3">
    <DcInlineError v-if="error" :error="error" />
    <div class="flex flex-wrap gap-2">
      <DcButton data-testid="tokendance-connect" size="sm" :disabled="connecting" @click="connect">
        <Spinner v-if="connecting" class="size-4" data-icon="inline-start" />
        <Icon v-else icon="lucide:external-link" class="size-4" data-icon="inline-start" />
        {{ t('settings.provider.tokenDanceConnect') }}
      </DcButton>
      <DcButton
        v-if="connecting"
        size="sm"
        variant="outline"
        data-testid="tokendance-cancel"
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

const { t } = useI18n()
const emit = defineEmits<{
  'auth-success': []
  'auth-error': [error: string]
}>()
const client = createOAuthClient()
const connecting = ref(false)
const error = ref('')
let cancelled = false

async function connect() {
  if (connecting.value) return
  connecting.value = true
  cancelled = false
  error.value = ''
  try {
    const connected = await client.connectTokenDance()
    if (cancelled) return
    if (connected) emit('auth-success')
    else error.value = t('settings.provider.loginFailed')
  } catch {
    if (cancelled) return
    error.value = t('settings.provider.loginFailed')
    emit('auth-error', error.value)
  } finally {
    connecting.value = false
  }
}

async function cancel() {
  if (!connecting.value || cancelled) return
  cancelled = true
  try {
    await client.cancelTokenDanceConnect()
  } catch {
    // The main process also cancels when this window closes.
    error.value = t('settings.provider.loginFailed')
  }
}

onUnmounted(() => void cancel())
</script>

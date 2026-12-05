<template>
  <div
    class="splash-shell"
    :class="{ 'splash-shell--manual-unlock': mode === 'unlock' || mode === 'recovery' }"
  >
    <div v-if="mode === 'unlock'" class="unlock-stage">
      <form class="unlock-panel unlock-panel--manual" @submit.prevent="submitUnlock">
        <div class="unlock-brand" aria-hidden="true">
          <div class="logo-dark" v-html="darkLogo" />
          <div class="logo-light" v-html="lightLogo" />
        </div>
        <div class="unlock-title">DeepChat</div>
        <div class="unlock-subtitle">Local database is encrypted</div>
        <label class="unlock-label" for="database-password">SQLite password</label>
        <input
          id="database-password"
          ref="passwordInput"
          v-model="password"
          class="unlock-input"
          type="password"
          autocomplete="current-password"
          autofocus
          :aria-invalid="Boolean(unlockMessage)"
          :aria-describedby="unlockMessage ? 'unlock-hint unlock-error' : 'unlock-hint'"
          :disabled="unlockSubmitting || isDebugPreview"
        />
        <div v-if="unlockMessage" id="unlock-error" class="unlock-message" role="alert">
          {{ unlockMessage }}
        </div>
        <div class="unlock-actions">
          <button
            class="unlock-button unlock-button--primary"
            type="submit"
            :disabled="!password || unlockSubmitting || isDebugPreview"
          >
            {{ unlockSubmitting ? 'Opening...' : 'Unlock' }}
          </button>
          <button
            class="unlock-button"
            type="button"
            :disabled="isDebugPreview"
            @click="cancelUnlock"
          >
            Quit
          </button>
        </div>
        <p id="unlock-hint" class="unlock-hint">
          {{ isDebugPreview ? t('settings.debug.splash.previewHint') : unlockHint }}
        </p>
      </form>
    </div>

    <div v-else-if="mode === 'recovery'" class="unlock-stage">
      <form class="unlock-panel unlock-panel--manual" @submit.prevent="submitRecoveryPassword">
        <div class="unlock-brand" aria-hidden="true">
          <div class="logo-dark" v-html="darkLogo" />
          <div class="logo-light" v-html="lightLogo" />
        </div>
        <div class="unlock-title">DeepChat</div>
        <div class="unlock-subtitle">{{ recoverySubtitle }}</div>
        <template v-if="recoveryNeedsPassword">
          <label class="unlock-label" for="database-recovery-password">SQLite password</label>
          <input
            id="database-recovery-password"
            ref="recoveryPasswordInput"
            v-model="password"
            class="unlock-input"
            type="password"
            autocomplete="current-password"
            autofocus
            :aria-invalid="recoveryInvalidPassword"
            :aria-describedby="recoveryMessage ? 'recovery-hint recovery-error' : 'recovery-hint'"
            :disabled="unlockSubmitting || isDebugPreview"
          />
        </template>
        <div v-if="recoveryMessage" id="recovery-error" class="unlock-message" role="alert">
          {{ recoveryMessage }}
        </div>
        <div class="unlock-actions">
          <button
            v-if="recoveryNeedsPassword"
            class="unlock-button unlock-button--primary"
            type="submit"
            :disabled="!password || unlockSubmitting || isDebugPreview"
          >
            {{ unlockSubmitting ? 'Opening...' : 'Unlock' }}
          </button>
          <button
            class="unlock-button"
            :class="{ 'unlock-button--primary': !recoveryNeedsPassword }"
            type="button"
            :disabled="unlockSubmitting || isDebugPreview"
            @click="requestStartEmpty"
          >
            {{ confirmingStartEmpty ? 'Confirm start empty' : 'Start empty' }}
          </button>
          <button
            class="unlock-button"
            type="button"
            :disabled="unlockSubmitting || isDebugPreview"
            @click="cancelRecovery"
          >
            Quit
          </button>
        </div>
        <p id="recovery-hint" class="unlock-hint">
          Original files will be kept at {{ recoveryPreservedPath }}.
        </p>
      </form>
    </div>

    <div v-else-if="mode === 'system-unlock'" class="orb-stage" role="status">
      <div class="unlock-panel unlock-panel--system">
        <div class="unlock-brand" aria-hidden="true">
          <div class="logo-dark" v-html="darkLogo" />
          <div class="logo-light" v-html="lightLogo" />
        </div>
        <div class="unlock-title">DeepChat</div>
        <div class="unlock-subtitle">Unlocking local database</div>
        <p class="unlock-hint">
          DeepChat is reading the saved password from the system credential store.
        </p>
      </div>
    </div>

    <div v-else class="loader-stage orb-stage" role="status" aria-label="DeepChat is starting">
      <div class="startup-brand" aria-hidden="true">
        <div class="logo-dark" v-html="darkLogo" />
        <div class="logo-light" v-html="lightLogo" />
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  type DatabaseRecoveryRequestPayload,
  type DatabaseUnlockProgressPayload,
  type DatabaseUnlockRequestPayload
} from '@shared/contracts/databaseSecurity'
import darkLogo from '@/assets/splash/logo-v3-dark.svg?raw'
import lightLogo from '@/assets/splash/logo-v3-light.svg?raw'
import type { SplashDebugMode } from '@shared/contracts/splash'

const { t } = useI18n()

const mode = ref<'loading' | 'system-unlock' | 'unlock' | 'recovery'>('loading')
const requestId = ref('')
const password = ref('')
const unlockReason = ref<DatabaseUnlockRequestPayload['reason']>('manual-required')
const recoveryKind = ref<DatabaseRecoveryRequestPayload['kind']>('true-corruption')
const recoveryPreservedPath = ref('')
const recoveryInvalidPassword = ref(false)
const recoveryQuarantineFailed = ref(false)
const confirmingStartEmpty = ref(false)
const safeStorageAvailable = ref(false)
const unlockSubmitting = ref(false)
const passwordInput = ref<HTMLInputElement | null>(null)
const recoveryPasswordInput = ref<HTMLInputElement | null>(null)
const isDebugPreview = ref(false)

const unlockMessage = computed(() => {
  if (unlockReason.value === 'invalid') {
    return 'Wrong password. Try again.'
  }
  return ''
})

const recoveryNeedsPassword = computed(() => recoveryKind.value === 'unreadable')

const recoverySubtitle = computed(() => {
  if (recoveryKind.value === 'unreadable') {
    return 'This database cannot be read. It may be encrypted or damaged.'
  }
  if (recoveryKind.value === 'orphaned-sidecar') {
    return 'A leftover database journal was found without its main file.'
  }
  return 'The local database is damaged.'
})

const recoveryMessage = computed(() => {
  if (recoveryQuarantineFailed.value) {
    return 'Could not move the original files. Try Start empty again or quit.'
  }
  if (recoveryInvalidPassword.value) {
    return 'Wrong password. Try again.'
  }
  return ''
})

const unlockHint = computed(() => {
  if (unlockReason.value === 'system-key-missing') {
    return 'The saved system credential is missing or cannot be decrypted. Enter the SQLite password once to unlock and save it again.'
  }
  if (!safeStorageAvailable.value) {
    return 'System unlock is unavailable on this device, so manual unlock is required.'
  }
  return 'Enter the SQLite password to unlock this database. Future startups can open automatically after it is saved to the system credential store.'
})

const focusPasswordInput = () => {
  void nextTick(() => {
    passwordInput.value?.focus()
  })
}

const handleDebugMode = (debugMode: SplashDebugMode) => {
  isDebugPreview.value = debugMode === 'unlock' || debugMode === 'recovery'
  requestId.value = ''
  password.value = ''
  unlockSubmitting.value = false
  confirmingStartEmpty.value = false
  if (debugMode === 'recovery') {
    recoveryKind.value = 'unreadable'
    recoveryPreservedPath.value = 'agent.db.corrupt.preview'
    recoveryInvalidPassword.value = false
    recoveryQuarantineFailed.value = false
  }
  mode.value = debugMode
}

const handleRecoveryRequest = (payload: DatabaseRecoveryRequestPayload) => {
  isDebugPreview.value = false
  requestId.value = payload.requestId
  recoveryKind.value = payload.kind
  recoveryPreservedPath.value = payload.preservedPath
  recoveryInvalidPassword.value = payload.invalidPassword === true
  recoveryQuarantineFailed.value = payload.quarantineFailed === true
  confirmingStartEmpty.value = false
  password.value = ''
  unlockSubmitting.value = false
  mode.value = 'recovery'
  if (payload.kind === 'unreadable') {
    void nextTick(() => {
      recoveryPasswordInput.value?.focus()
    })
  }
}

const handleUnlockRequest = (payload: DatabaseUnlockRequestPayload) => {
  isDebugPreview.value = false
  requestId.value = payload.requestId
  unlockReason.value = payload.reason
  safeStorageAvailable.value = payload.safeStorageAvailable
  password.value = ''
  unlockSubmitting.value = false
  mode.value = 'unlock'
  focusPasswordInput()
}

const handleUnlockProgress = (payload: DatabaseUnlockProgressPayload) => {
  isDebugPreview.value = false
  unlockSubmitting.value = false
  if (payload.active) {
    safeStorageAvailable.value = payload.safeStorageAvailable
    mode.value = 'system-unlock'
    return
  }
  if (mode.value === 'system-unlock') {
    mode.value = 'loading'
  }
}

const submitUnlock = () => {
  if (isDebugPreview.value || !requestId.value || !password.value || unlockSubmitting.value) {
    return
  }
  unlockSubmitting.value = true
  window.deepchatSplash.submitUnlock({
    requestId: requestId.value,
    password: password.value
  })
  password.value = ''
}

const submitRecoveryPassword = () => {
  if (
    !requestId.value ||
    !password.value ||
    unlockSubmitting.value ||
    !recoveryNeedsPassword.value
  ) {
    return
  }
  unlockSubmitting.value = true
  window.deepchatSplash.submitRecovery({
    requestId: requestId.value,
    action: 'password',
    password: password.value
  })
  password.value = ''
}

const requestStartEmpty = () => {
  if (!requestId.value || unlockSubmitting.value) {
    return
  }
  if (!confirmingStartEmpty.value) {
    confirmingStartEmpty.value = true
    return
  }
  unlockSubmitting.value = true
  window.deepchatSplash.submitRecovery({
    requestId: requestId.value,
    action: 'start-empty'
  })
}

const cancelRecovery = () => {
  if (!requestId.value) {
    return
  }
  const canceledRequestId = requestId.value
  unlockSubmitting.value = false
  window.deepchatSplash.cancelRecovery({
    requestId: canceledRequestId
  })
  requestId.value = ''
  password.value = ''
  confirmingStartEmpty.value = false
  mode.value = 'loading'
}

const cancelUnlock = () => {
  if (isDebugPreview.value || !requestId.value) {
    return
  }
  const canceledRequestId = requestId.value
  unlockSubmitting.value = false
  window.deepchatSplash.cancelUnlock({
    requestId: canceledRequestId
  })
  requestId.value = ''
  password.value = ''
  unlockReason.value = 'manual-required'
  safeStorageAvailable.value = false
  mode.value = 'loading'
}

const cleanupListeners: Array<() => void> = []

onMounted(() => {
  cleanupListeners.push(
    window.deepchatSplash.onUnlockRequest(handleUnlockRequest),
    window.deepchatSplash.onUnlockProgress(handleUnlockProgress),
    window.deepchatSplash.onRecoveryRequest(handleRecoveryRequest),
    window.deepchatSplash.onDebugMode(handleDebugMode)
  )
})

onBeforeUnmount(() => {
  for (const cleanup of cleanupListeners.splice(0)) {
    cleanup()
  }
})
</script>

<style scoped>
.splash-shell {
  display: grid;
  place-items: center;
  width: 100%;
  height: 100vh;
  overflow: hidden;
  background: transparent;
  color: var(--foreground);
  user-select: none;
}
.orb-stage {
  display: grid;
  place-items: center;
  width: min(340px, 100vw, 100vh);
  aspect-ratio: 1;
  border: 1px solid var(--border);
  border-radius: 50%;
  background: var(--card);
}
.unlock-stage {
  display: grid;
  align-items: safe center;
  justify-items: center;
  width: 100%;
  height: 100%;
  padding: 12px;
  overflow: auto;
  background: var(--container);
}
.unlock-panel {
  display: flex;
  flex-direction: column;
  gap: 8px;
  width: min(380px, 100%);
  padding: 16px 20px;
}
.unlock-panel--manual {
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--card);
  box-shadow: var(--dc-panel-shadow);
}
.unlock-panel--system {
  align-items: center;
  text-align: center;
  width: 80%;
}
.unlock-brand {
  width: 48px;
}
.startup-brand {
  width: 132px;
}
.logo-dark {
  display: none;
}
@media (prefers-color-scheme: dark) {
  .logo-dark {
    display: block;
  }
  .logo-light {
    display: none;
  }
}
.splash-shell :deep(svg) {
  display: block;
  width: 100%;
  height: auto;
}
.unlock-title {
  font-size: 1.375rem;
  font-weight: 600;
  line-height: 1.25;
}
.unlock-subtitle,
.unlock-hint {
  color: var(--muted-foreground);
}
.unlock-subtitle,
.unlock-input,
.unlock-button {
  font-size: 0.8125rem;
}
.unlock-label,
.unlock-hint,
.unlock-message {
  font-size: 0.75rem;
}
.unlock-label {
  font-weight: 500;
}
.unlock-actions {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 8px;
}
.unlock-input,
.unlock-button {
  min-height: 2.125rem;
  border: 1px solid var(--input);
  border-radius: 6px;
  padding: 0 10px;
  background: var(--card);
  color: var(--foreground);
}
.unlock-input {
  width: 100%;
  box-shadow: var(--dc-field-shadow);
}
.unlock-input[aria-invalid='true'] {
  border-color: var(--destructive);
}
.unlock-button:enabled {
  cursor: pointer;
}
.unlock-button:enabled:hover {
  background: var(--accent);
}
.unlock-button--primary {
  border-color: var(--primary);
  background: var(--primary);
  color: var(--primary-foreground);
}
.unlock-button--primary:enabled:hover {
  background: color-mix(in srgb, var(--primary) 90%, var(--card));
}
.unlock-button:disabled {
  opacity: 0.5;
}
.unlock-input:focus-visible,
.unlock-button:focus-visible {
  outline: 2px solid var(--ring);
  outline-offset: 2px;
}
.unlock-hint {
  overflow-wrap: anywhere;
}
.unlock-message {
  color: var(--destructive);
}
@media (prefers-reduced-motion: no-preference) {
  .startup-brand {
    animation: logo-appear 180ms ease-out;
  }
}
@keyframes logo-appear {
  from {
    opacity: 0.3;
    transform: translateY(3px);
  }
}
</style>

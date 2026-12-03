<template>
  <div class="activity-overlay" :class="{ reduced: reducedMotion }" aria-hidden="true">
    <div class="halo" :class="{ active: haloVisible }" />
  </div>
</template>

<script setup lang="ts">
import { onBeforeUnmount, ref } from 'vue'
import type { YoBrowserActivityPayload } from '@shared/types/browser'

const HALO_SETTLE_MS = 900
const ACTIVITY_SAFETY_TTL_MS = 2500

const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches
const pendingActivities = new Map<string, number>()
const activityCleanupTimers = new Map<string, number>()
const haloVisible = ref(false)
let haloFadeTimer: number | null = null

const setHaloActive = () => {
  if (haloFadeTimer !== null) {
    window.clearTimeout(haloFadeTimer)
    haloFadeTimer = null
  }
  haloVisible.value = true
}

const scheduleHaloFade = () => {
  if (pendingActivities.size > 0) {
    return
  }

  if (haloFadeTimer !== null) {
    window.clearTimeout(haloFadeTimer)
  }

  haloFadeTimer = window.setTimeout(() => {
    haloVisible.value = false
    haloFadeTimer = null
  }, HALO_SETTLE_MS)
}

const completeActivity = (id: string) => {
  pendingActivities.delete(id)
  const cleanupTimer = activityCleanupTimers.get(id)
  if (cleanupTimer !== undefined) {
    window.clearTimeout(cleanupTimer)
    activityCleanupTimers.delete(id)
  }
  scheduleHaloFade()
}

const startActivity = (payload: YoBrowserActivityPayload) => {
  const existingCleanupTimer = activityCleanupTimers.get(payload.id)
  if (existingCleanupTimer !== undefined) {
    window.clearTimeout(existingCleanupTimer)
    activityCleanupTimers.delete(payload.id)
  }

  pendingActivities.set(payload.id, Date.now())
  setHaloActive()

  const cleanupTimer = window.setTimeout(() => {
    activityCleanupTimers.delete(payload.id)
    completeActivity(payload.id)
  }, ACTIVITY_SAFETY_TTL_MS)
  activityCleanupTimers.set(payload.id, cleanupTimer)
}

const handleActivity = (payload: YoBrowserActivityPayload) => {
  if (payload.phase === 'started') {
    startActivity(payload)
    return
  }

  completeActivity(payload.id)
}

const stopActivityListener = window.yoBrowserOverlay.onActivityChanged(handleActivity)

onBeforeUnmount(() => {
  stopActivityListener()

  if (haloFadeTimer !== null) {
    window.clearTimeout(haloFadeTimer)
  }

  activityCleanupTimers.forEach((timer) => window.clearTimeout(timer))
  activityCleanupTimers.clear()
})
</script>

<style scoped>
.activity-overlay {
  position: fixed;
  inset: 0;
  pointer-events: none;
  overflow: hidden;
}

.halo {
  position: absolute;
  inset: 2px;
  /* The dark and light strokes keep activity visible over arbitrary guest content. */
  border: 2px solid #56565c;
  border-radius: 8px;
  box-shadow: inset 0 0 0 1px #f6f6f7;
  opacity: 0;
  transition: opacity 140ms ease-out;
}

.halo.active {
  opacity: 1;
}

.reduced .halo {
  transition: none;
}
</style>

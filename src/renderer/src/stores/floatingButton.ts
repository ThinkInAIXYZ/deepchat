import { defineStore } from 'pinia'
import { ref, onScopeDispose } from 'vue'
import { createConfigClient } from '../../api/ConfigClient'

export const useFloatingButtonStore = defineStore('floatingButton', () => {
  const configClient = createConfigClient()

  const enabled = ref<boolean>(false)
  let listenerRegistered = false
  let stateRevision = 0
  let initialization: Promise<void> | null = null
  let removeFloatingButtonListener: (() => void) | null = null

  const getFloatingButtonEnabled = async (): Promise<boolean> => {
    try {
      return await configClient.getFloatingButtonEnabled()
    } catch (error) {
      console.error('Failed to get floating button enabled status:', error)
      return false
    }
  }

  const setupFloatingButtonListener = () => {
    if (listenerRegistered) {
      return
    }

    listenerRegistered = true
    removeFloatingButtonListener = configClient.onFloatingButtonChanged((payload) => {
      stateRevision += 1
      enabled.value = Boolean(payload.enabled)
    })
  }

  const setFloatingButtonEnabled = async (value: boolean) => {
    const previousEnabled = enabled.value
    const requestRevision = ++stateRevision
    enabled.value = Boolean(value)
    try {
      await configClient.setFloatingButtonEnabled(value)
    } catch (error) {
      if (requestRevision === stateRevision) {
        enabled.value = previousEnabled
      }
      console.error('Failed to set floating button enabled status:', error)
    }
  }

  const initializeState = async () => {
    if (initialization) {
      return initialization
    }

    const task = (async () => {
      try {
        setupFloatingButtonListener()
        const snapshotRevision = stateRevision
        const currentEnabled = await getFloatingButtonEnabled()
        if (snapshotRevision === stateRevision) {
          enabled.value = currentEnabled
        }
      } catch (error) {
        console.error('Failed to initialize floating button state:', error)
      }
    })()

    initialization = task
    return task
  }

  void initializeState()

  onScopeDispose(() => {
    removeFloatingButtonListener?.()
    removeFloatingButtonListener = null
    listenerRegistered = false
    initialization = null
    stateRevision += 1
  })

  return {
    enabled,

    getFloatingButtonEnabled,
    setFloatingButtonEnabled,
    initializeState
  }
})

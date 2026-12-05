import { createDialogClient } from '@api/DialogClient'
import type { DialogRequest, DialogResponse } from '@shared/types/dialog'
import { defineStore } from 'pinia'
import { getCurrentScope, onScopeDispose, ref } from 'vue'

export const useDialogStore = defineStore('dialog', () => {
  const dialogClient = createDialogClient()
  const dialogRequest = ref<DialogRequest | null>(null)
  const showDialog = ref(false)
  const timeoutMilliseconds = ref(0)
  let unsubscribeDialogRequested: (() => void) | null = null
  let timer: NodeJS.Timeout | null = null

  const clearTimer = () => {
    if (timer) {
      clearInterval(timer)
      timer = null
    }
  }

  const startCountdown = (timeout: number, defaultResponse: DialogResponse) => {
    timeoutMilliseconds.value = timeout
    clearTimer()
    timer = setInterval(() => {
      if (timeoutMilliseconds.value > 0) {
        timeoutMilliseconds.value -= 100
      } else {
        clearTimer()
        handleResponse(defaultResponse)
      }
    }, 100)
  }

  const setupUpdateListener = () => {
    unsubscribeDialogRequested = dialogClient.onRequested(async (event: DialogRequest) => {
      try {
        if (!event || !event.id || !event.title) {
          console.error('[DialogStore] Invalid dialog request:', event)
          return
        }

        if (dialogRequest.value) {
          try {
            await handleError(dialogRequest.value.id)
          } catch (error) {
            console.error('[DialogStore] Failed to clear previous dialog:', error)
          }
        }

        const { timeout, buttons } = event
        const defaultButton = buttons.find((btn) => btn.default)
        if (timeout > 0 && buttons && defaultButton) {
          startCountdown(timeout, {
            id: event.id,
            button: defaultButton.key
          })
        }

        dialogRequest.value = event
        showDialog.value = true
      } catch (error) {
        console.error('[DialogStore] Error processing dialog request:', error)
      }
    })
  }

  const removeUpdateListener = () => {
    clearTimer()
    unsubscribeDialogRequested?.()
    unsubscribeDialogRequested = null
  }

  const handleResponse = async (response: DialogResponse) => {
    try {
      clearTimer()
      if (!dialogRequest.value) {
        console.warn('No dialog request to respond')
        return
      }
      await dialogClient.handleDialogResponse(response)
    } catch (error) {
      console.error('[DialogStore] Error handling dialog response:', error)
    } finally {
      dialogRequest.value = null
      showDialog.value = false
    }
  }

  const handleError = async (id: string) => {
    try {
      clearTimer()
      await dialogClient.handleDialogError(id)
    } catch (error) {
      console.error('[DialogStore] Error handling dialog error:', error)
    } finally {
      dialogRequest.value = null
      showDialog.value = false
    }
  }

  setupUpdateListener()
  if (getCurrentScope()) {
    onScopeDispose(removeUpdateListener)
  }

  return {
    timeoutMilliseconds,
    dialogRequest,
    showDialog,
    handleResponse
  }
})

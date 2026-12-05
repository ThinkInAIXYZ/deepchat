import { ref, onUnmounted } from 'vue'

export function useDragAndDrop() {
  const isDragging = ref(false)
  const dragCounter = ref(0)
  let dragLeaveTimer: number | null = null

  const handleDragEnter = (e: DragEvent) => {
    dragCounter.value++

    if (e.dataTransfer?.types.includes('Files')) {
      isDragging.value = true
    }
  }

  const handleDragOver = (e: DragEvent) => {
    e.preventDefault()
    e.stopPropagation()

    if (dragLeaveTimer) {
      clearTimeout(dragLeaveTimer)
      dragLeaveTimer = null
    }
  }

  const handleDragLeave = () => {
    dragCounter.value--

    if (dragCounter.value <= 0) {
      if (dragLeaveTimer) clearTimeout(dragLeaveTimer)

      dragLeaveTimer = window.setTimeout(() => {
        if (dragCounter.value <= 0) {
          isDragging.value = false
          dragCounter.value = 0
        }
        dragLeaveTimer = null
      }, 50)
    }
  }

  const resetDragState = () => {
    isDragging.value = false
    dragCounter.value = 0

    if (dragLeaveTimer) {
      clearTimeout(dragLeaveTimer)
      dragLeaveTimer = null
    }
  }

  onUnmounted(() => {
    if (dragLeaveTimer) {
      clearTimeout(dragLeaveTimer)
      dragLeaveTimer = null
    }
  })

  return {
    isDragging,

    handleDragEnter,
    handleDragOver,
    handleDragLeave,
    resetDragState
  }
}

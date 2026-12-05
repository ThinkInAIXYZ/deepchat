import { ref, computed } from 'vue'

import type { Editor } from '@tiptap/vue-3'

import { searchHistory } from '@/lib/searchHistory'

export function useInputHistory(editor: Editor | null, t: (key: string) => string) {
  const currentHistoryPlaceholder = ref('')
  const showHistoryPlaceholder = ref(false)
  let editorInstance: Editor | null = editor

  const dynamicPlaceholder = computed(() => {
    if (currentHistoryPlaceholder.value) {
      return `${currentHistoryPlaceholder.value} ${t('chat.input.historyPlaceholder')}`
    }
    return t('chat.input.placeholder')
  })

  const updatePlaceholder = () => {
    if (!editorInstance) return
    const { state } = editorInstance
    editorInstance.view.updateState(state)
  }

  const setEditor = (newEditor: Editor) => {
    editorInstance = newEditor
  }

  const setHistoryPlaceholder = (text: string) => {
    currentHistoryPlaceholder.value = text
    showHistoryPlaceholder.value = true
    updatePlaceholder()
  }

  const clearHistoryPlaceholder = () => {
    currentHistoryPlaceholder.value = ''
    showHistoryPlaceholder.value = false
    updatePlaceholder()
    searchHistory.resetIndex()
  }

  const handleArrowKey = (direction: 'up' | 'down', currentContent: string): boolean => {
    if (currentContent.trim()) {
      return false
    }

    if (direction === 'up') {
      const previousSearch = searchHistory.getPrevious()
      if (previousSearch !== null) {
        setHistoryPlaceholder(previousSearch)
        return true
      }
    } else if (direction === 'down') {
      const nextSearch = searchHistory.getNext()
      if (nextSearch !== null) {
        setHistoryPlaceholder(nextSearch)
        return true
      } else {
        currentHistoryPlaceholder.value = ''
        showHistoryPlaceholder.value = false
        updatePlaceholder()
        searchHistory.resetIndex()
        return true
      }
    }

    return false
  }

  const confirmHistoryPlaceholder = () => {
    if (currentHistoryPlaceholder.value && editorInstance) {
      editorInstance.commands.setContent(currentHistoryPlaceholder.value)
      clearHistoryPlaceholder()
      return true
    }
    return false
  }

  const addToHistory = (text: string) => {
    searchHistory.addSearch(text)
  }

  const initHistory = () => {
    searchHistory.resetIndex()
  }

  return {
    currentHistoryPlaceholder: computed(() => currentHistoryPlaceholder.value),
    showHistoryPlaceholder: computed(() => showHistoryPlaceholder.value),
    dynamicPlaceholder,

    setEditor,
    setHistoryPlaceholder,
    clearHistoryPlaceholder,
    handleArrowKey,
    confirmHistoryPlaceholder,
    addToHistory,
    initHistory,
    updatePlaceholder
  }
}

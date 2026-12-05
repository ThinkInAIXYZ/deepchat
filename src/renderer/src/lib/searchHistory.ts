export class SearchHistory {
  private history: string[] = []
  private currentIndex: number = -1
  maxHistorySize: number = 100
  constructor(maxHistorySize = 100) {
    this.history = []
    this.currentIndex = 0
    this.maxHistorySize = maxHistorySize
  }

  addSearch(query: string) {
    if (query && query !== this.history[this.history.length - 1]) {
      if (this.history.length >= this.maxHistorySize) {
        this.history.shift()
      }
      this.history.push(query)
      this.currentIndex = this.history.length
    }
  }

  getPrevious() {
    if (this.currentIndex > 0) {
      this.currentIndex--
      return this.history[this.currentIndex]
    }
    return null
  }

  getNext() {
    if (this.currentIndex < this.history.length - 1) {
      this.currentIndex++
      return this.history[this.currentIndex]
    }
    return null
  }
  resetIndex() {
    this.currentIndex = this.history.length
  }
  clearHistory() {
    this.history.length = 0
    this.currentIndex = -1
    console.log('Search history cleared')
  }

  insertAtCurrent(query: string) {
    if (!query || query.trim() === '') return

    const trimmedQuery = query.trim()

    if (this.currentIndex >= this.history.length) {
      this.addSearch(trimmedQuery)
      return
    }

    if (this.history[this.currentIndex] === trimmedQuery) {
      return
    }

    if (this.history[this.history.length - 1] === trimmedQuery) {
      return
    }

    if (this.history.length >= this.maxHistorySize) {
      this.history.shift()
      this.currentIndex = Math.max(0, this.currentIndex - 1)
    }

    this.history.splice(this.currentIndex, 0, trimmedQuery)
    this.currentIndex = this.history.length

    console.log('Search history inserted at current position:', this.history)
  }
}

export const searchHistory = new SearchHistory(100)

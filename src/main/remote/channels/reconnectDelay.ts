export class ReconnectDelay {
  cancel: (() => void) | null = null

  async wait(ms: number, stopRequested: boolean, signal?: AbortSignal): Promise<void> {
    await new Promise<void>((resolve, reject) => {
      if (stopRequested) {
        resolve()
        return
      }
      if (signal?.aborted) {
        reject(new DOMException('Aborted', 'AbortError'))
        return
      }

      const finish = () => {
        cleanup()
        resolve()
      }
      const handleAbort = () => {
        const error = new DOMException('Aborted', 'AbortError')
        cleanup()
        reject(error)
      }
      const timeout = setTimeout(finish, ms)
      const cleanup = () => {
        clearTimeout(timeout)
        signal?.removeEventListener('abort', handleAbort)
        if (this.cancel === finish) this.cancel = null
      }
      this.cancel = finish
      signal?.addEventListener('abort', handleAbort, { once: true })
    })
  }
}

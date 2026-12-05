import {
  clearKaTeXWorker,
  clearMermaidWorker,
  setKaTeXWorker,
  setCustomComponents,
  setMermaidWorker,
  setStreamDiffsWorkerPool,
  terminateStreamDiffsWorkerPool,
  terminateWorker,
  type StreamDiffsWorkerPoolLike
} from 'markstream-vue'

import InfographicBlock from '@/components/markdown/InfographicBlock.vue'

setCustomComponents({ infographic: InfographicBlock })

let KatexWorkerConstructor: (new () => Worker) | null = null
let MermaidWorkerConstructor: (new () => Worker) | null = null
let DiffsWorkerConstructor: (new () => Worker) | null = null

let diffsWorkerPool: StreamDiffsWorkerPoolLike | null = null

const STREAM_DIFFS_POOL_SIZE = 4

const STREAM_DIFFS_THEME = { dark: 'vitesse-dark', light: 'vitesse-light' } as const

interface MarkdownWorkers {
  katex: Worker
  mermaid: Worker
}

const globalScope = globalThis as typeof globalThis & {
  __markdownWorkers?: MarkdownWorkers
}

let initialized = false
let cleanupRegistered = false

function cleanupMarkdownWorkers(): void {
  const workers = globalScope.__markdownWorkers
  if (workers) {
    workers.katex.terminate()
    workers.mermaid.terminate()
    globalScope.__markdownWorkers = undefined
  }
  clearKaTeXWorker()
  clearMermaidWorker()
  terminateWorker()
  terminateStreamDiffsWorkerPool()
  diffsWorkerPool = null
  initialized = false
}

export function _resetForTesting(): void {
  cleanupMarkdownWorkers()
  if (cleanupRegistered) {
    window.removeEventListener('beforeunload', cleanupMarkdownWorkers)
    cleanupRegistered = false
  }
  KatexWorkerConstructor = null
  MermaidWorkerConstructor = null
  DiffsWorkerConstructor = null
}

async function loadWorkerConstructors(): Promise<void> {
  if (KatexWorkerConstructor && MermaidWorkerConstructor) {
    return
  }

  try {
    const [katexModule, mermaidModule] = await Promise.all([
      import('markstream-vue/workers/katexRenderer.worker?worker&inline'),
      import('markstream-vue/workers/mermaidParser.worker?worker&inline')
    ])

    KatexWorkerConstructor = katexModule.default
    MermaidWorkerConstructor = mermaidModule.default
  } catch (error) {
    console.error('Failed to load markdown worker constructors:', error)
    throw error
  }
}

async function loadDiffsWorkerConstructor(): Promise<void> {
  if (DiffsWorkerConstructor) {
    return
  }

  try {
    const module = await import('@pierre/diffs/worker/worker.js?worker')
    DiffsWorkerConstructor = module.default
  } catch (error) {
    console.error('Failed to load stream-diffs worker constructor:', error)
    throw error
  }
}

function registerCleanup(): void {
  if (cleanupRegistered) {
    return
  }

  cleanupRegistered = true

  window.addEventListener('beforeunload', cleanupMarkdownWorkers)
}

async function ensureStreamDiffsWorkerPool(): Promise<void> {
  if (diffsWorkerPool) {
    return
  }

  try {
    await loadDiffsWorkerConstructor()

    const DiffsWorker = DiffsWorkerConstructor
    if (!DiffsWorker) {
      throw new Error('Diffs worker constructor not available after loading')
    }

    const { getOrCreateWorkerPoolSingleton } = await import('@pierre/diffs/worker')
    const pool = getOrCreateWorkerPoolSingleton({
      poolOptions: {
        poolSize: STREAM_DIFFS_POOL_SIZE,
        workerFactory: () => new DiffsWorker()
      },
      highlighterOptions: {
        theme: STREAM_DIFFS_THEME
      }
    })

    setStreamDiffsWorkerPool(pool)
    diffsWorkerPool = pool
  } catch (error) {
    console.error('Failed to initialize stream-diffs worker pool:', error)
    try {
      const { terminateWorkerPoolSingleton } = await import('@pierre/diffs/worker')
      terminateWorkerPoolSingleton()
    } catch {}
  }
}

export async function ensureMarkdownWorkers(): Promise<void> {
  await ensureStreamDiffsWorkerPool()

  if (initialized && globalScope.__markdownWorkers) {
    return
  }

  if (globalScope.__markdownWorkers) {
    initialized = true
    return
  }

  try {
    await loadWorkerConstructors()

    if (!KatexWorkerConstructor || !MermaidWorkerConstructor) {
      throw new Error('Worker constructors not available after loading')
    }

    if (!globalScope.__markdownWorkers) {
      const katex = new KatexWorkerConstructor()
      const mermaid = new MermaidWorkerConstructor()
      globalScope.__markdownWorkers = { katex, mermaid }

      setKaTeXWorker(katex)
      setMermaidWorker(mermaid)
    }

    initialized = true

    registerCleanup()
  } catch (error) {
    console.error('Failed to initialize markdown workers:', error)
    terminateStreamDiffsWorkerPool()
    diffsWorkerPool = null
    throw error
  }
}

export function areMarkdownWorkersInitialized(): boolean {
  return initialized && !!globalScope.__markdownWorkers
}

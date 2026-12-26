type DuckDbModule = typeof import('@duckdb/node-api')

let duckDbPromise: Promise<DuckDbModule> | null = null

export function loadDuckDb(): Promise<DuckDbModule> {
  duckDbPromise ??= import('@duckdb/node-api').catch((error: unknown) => {
    duckDbPromise = null
    throw error
  })
  return duckDbPromise
}

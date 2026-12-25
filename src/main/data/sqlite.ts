import StorageProxyDatabase, {
  type RunResult,
  type SqliteOpenOptions,
  type SqliteStatement,
  type SqliteTransaction
} from './storageProxyDatabase'

class Database extends StorageProxyDatabase {}

// eslint-disable-next-line @typescript-eslint/no-namespace
namespace Database {
  export type Database = StorageProxyDatabase
  export type Statement<
    BindParameters extends unknown[] | Record<string, unknown> = unknown[],
    Result = unknown
  > = SqliteStatement<BindParameters, Result>
  export type Transaction<F extends (...args: any[]) => any = (...args: any[]) => any> =
    SqliteTransaction<F>
  export type Options = SqliteOpenOptions
  export type RunResult = import('./storageProxyDatabase').RunResult
}

export { Database }
export type { RunResult, SqliteOpenOptions, SqliteStatement, SqliteTransaction }
export default Database

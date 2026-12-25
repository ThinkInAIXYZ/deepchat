export class LegacyVssUnavailableError extends Error {
  constructor(message: string, options?: ErrorOptions) {
    super(message, options)
    this.name = 'LegacyVssUnavailableError'
  }
}

export function escapeDuckDbSqlPath(filePath: string): string {
  return filePath.replace(/\\/g, '\\\\').replace(/'/g, "''")
}

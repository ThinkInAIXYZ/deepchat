export const SCHEMA_TABLES_NOT_CREATED_ON_FRESH_INSTALL = [
  'conversations',
  'messages',
  'message_attachments'
] as const

const schemaTablesNotCreatedOnFreshInstall = new Set<string>(
  SCHEMA_TABLES_NOT_CREATED_ON_FRESH_INSTALL
)

export function isSchemaTableCreatedOnFreshInstall(tableName: string): boolean {
  return !schemaTablesNotCreatedOnFreshInstall.has(tableName)
}

export function getSchemaTablesNotCreatedOnFreshInstall(): string[] {
  return [...SCHEMA_TABLES_NOT_CREATED_ON_FRESH_INSTALL]
}

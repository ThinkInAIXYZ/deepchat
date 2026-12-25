import type Database from '@/data/sqlite'

export interface SchemaColumnSpec {
  name: string
  declaredType: string | null
  addColumnSql?: string
  checkType?: boolean
}

export interface SchemaIndexSpec {
  name: string
  createSql: string
}

export interface SchemaTableSpec {
  name: string
  createSql: string
  createdOnFreshInstall: boolean
  columns: SchemaColumnSpec[]
  indexes: SchemaIndexSpec[]
  afterRepair?: (db: Database.Database, addedColumns: ReadonlySet<string>) => void
}

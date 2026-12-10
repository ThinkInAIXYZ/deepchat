# Schema Discovery

The source tree, migrations and the database itself are the authority for table and column names.
Do not treat a copied schema snapshot as a stable contract across app versions.

## Before Querying

1. Read the schema version from the database before assuming any table or column exists.
2. List the live schema and inspect the definitions for the tables you need.
3. For a repository checkout, inspect the owning data modules and migrations instead of relying on
   a prose schema.
4. Re-run discovery for every source version you support.

## Semantic Caveats

These points are not obvious from column names alone.

### Sessions And Transcript

- A session may be bound to a native agent profile. In that case native history is authoritative
  and SQLite message rows may contain only a cached projection or legacy content.
- Use the session export for a readable transcript and the full backup for restorable native
  history. A copied database alone may not contain the native payload.
- Structured user content and assistant blocks may be absent in older data. Fall back to the
  message content representation only after checking for the structured rows.

### Configuration

- Provider records split common scalar fields into queryable columns and the remaining provider
  object into a JSON payload. Reconstruct by overlaying scalar columns on the parsed payload.
- Model rows are split by source, and enabled state is stored separately from the model definition.
- Sensitive settings may be marked as such; treat the marking as a redaction requirement, not as
  encryption.

### Legacy Data

- An older conversation/message schema may coexist with the current session tables. Prefer the
  current tables when populated, and use the legacy tables only for data that has no current
  representation.
- A legacy encrypted database may exist when the current database is absent. Follow the separate
  access flow instead of assuming the same key material.

## Change Discipline

- A schema change requires updating the owning migration and all import-facing fallbacks; this
  reference should not be edited to describe a new column.
- If a consumer needs a stable external contract, define it in that consumer rather than freezing
  the internal database layout.

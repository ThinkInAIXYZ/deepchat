# Import Recipes

Use this reference when turning DeepChat data into an importer or migration tool. Discover the
live schema first; the recipes describe behavior and ordering, not table or column spellings.

## Native Sessions

For a readable transcript, use DeepChat's session export. For raw events, attachments or restorable
history, keep the full backup with its native payload and restore it through DeepChat. A copied
application database alone may only contain a projection for bound sessions.

## Read-Only App Data And Legacy Transcript Export

1. Locate and snapshot the database before opening it.
2. Open it with the flow in `sqlite-access.md`, using read-only access or a closed copy.
3. Read provider definitions, model rows, enabled state and model configuration from their owning
   tables after schema discovery.
4. Read sessions, then messages in their persisted order.
5. Hydrate structured user content and assistant blocks when present; fall back to the message
   content representation for older data.
6. Export to the target format, redacting secrets unless the user explicitly opts in.

## Provider Config Import

Preserve the provider identity, display name, transport family, endpoint, enabled and custom flags,
capability source and model configuration. Include credentials only with explicit user consent.

Do not reconstruct a provider from its JSON payload alone: common scalar fields are deliberately
stored separately for queryability and migration.

## Session And Message Import

A neutral target shape needs:

- session identity, title, owning agent, project location, provider and model selection, and
  creation/update times;
- message identity, ordering, role, status, content, metadata, and creation/update times;
- structured file and link references for user messages;
- an ordered assistant block array rather than flattened text when the source provides one.

Tool calls, tool results, reasoning, images, action prompts and error blocks may all appear as
assistant blocks. Preserve their order and type.

## Handling Partial Or Old Rows

- If structured user or assistant rows are missing, fall back to the message content.
- If the current session tables are missing, use the legacy conversation path.
- If the current database is missing, check whether a legacy encrypted database exists.
- If a column is missing, consult the schema version and use the nearest supported fallback rather
  than failing the whole import.

## Writing Back Into DeepChat

Avoid third-party direct writes to a live database.

If a tool must produce data for DeepChat:

- Prefer an export file or backup package that DeepChat imports through its own code.
- If implementing inside DeepChat, use the owning session and provider services.
- For a controlled legacy fixture, keep each table group internally consistent and preserve the
  message content fallback.
- Do not edit encryption metadata directly after rekeying; use the application's migration flow.

## Secret Handling Checklist

Require explicit opt-in before exporting:

- provider API keys and OAuth material;
- MCP environment variables and custom headers;
- settings marked sensitive;
- request trace headers and bodies;
- user file paths;
- chat content, system prompts, summaries and project paths.

## Useful Consistency Checks

After importing from a copied database:

- run the database's integrity check;
- compare session, projected session and message counts;
- look for messages whose session no longer exists;
- for encrypted databases, validate access before any import work.

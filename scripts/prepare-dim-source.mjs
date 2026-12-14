import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { patchDesktopForkAgents, patchDesktopForkStore } from './dim-desktop-fork-patch.mjs'
import {
  patchDesktopRuntimeExports,
  patchDesktopRuntimeTransport
} from './dim-desktop-runtime-patch.mjs'
import { patchDesktopHistoryStorage } from './dim-desktop-storage-patch.mjs'
import {
  patchDesktopVisibilityCatalog,
  patchDesktopVisibilityExport
} from './dim-desktop-visibility-patch.mjs'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const lock = JSON.parse(await readFile(path.join(root, 'resources/dim-runtime-lock.json'), 'utf8'))
const directory = path.join(root, 'native/dim-source')
function git(args) {
  const result = spawnSync('git', ['-C', directory, ...args], {
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024,
    windowsHide: true
  })
  if (result.error || result.status !== 0)
    throw new Error(`Cannot prepare pinned dim source: ${result.stderr}`)
  return result.stdout.trim()
}
await mkdir(directory, { recursive: true })
try {
  await readFile(path.join(directory, '.git/HEAD'))
} catch {
  git(['init', '--quiet'])
  git(['config', 'core.autocrlf', 'false'])
  git(['fetch', '--quiet', '--depth=1', 'https://github.com/arcships/dim', lock.sourceCommit])
  git(['checkout', '--quiet', '--detach', 'FETCH_HEAD'])
}
if (git(['rev-parse', 'HEAD']) !== lock.sourceCommit)
  throw new Error('Pinned dim source revision mismatch')
if (git(['ls-files', '--others', '--exclude-standard']))
  throw new Error('Pinned dim source contains untracked files')
const filename = 'crates/dim-app-server/src/provider.rs'
const original = git(['show', `HEAD:${filename}`]) + '\n'
const before = 'Self::keyed(names, false, true)'
const after = 'Self::keyed(names, true, true)'
if (original.split(before).length !== 2) throw new Error('Native credential extension seam changed')
const assembled = original.replace(before, after)
const headerBefore =
  '            let mut headers = record.headers;\n            let mut bearer = None;'
const headerAfter = `            let mut headers = record.headers;
            // DeepChat product connection: never persist resolved custom header values.
            // Explicit references share ProviderSecretHost's cancellation and validation boundary.
            for (name, value) in &mut headers {
                if let Some(reference) = value.strip_prefix("deepchat-header-ref:v1:") {
                    let resolved = self.credential(
                        provider_id,
                        &Some(StaticCredential::Reference { reference: reference.to_owned() }),
                        &StaticAuth::CustomHeader { header_name: name.clone() },
                        cancel,
                    ).await?;
                    let Some(ProviderSecret::Token(secret)) = resolved else {
                        return Err(failure("Invalid provider header reference"));
                    };
                    *value = secret;
                }
            }
            let mut bearer = None;`
if (assembled.split(headerBefore).length !== 2)
  throw new Error('Native header reference extension seam changed')
const headersExpected = assembled.replace(headerBefore, headerAfter)
const activityBefore = `    async fn owned<T: Send + 'static, E: From<HostError> + Send + 'static>(`
if (headersExpected.split(activityBefore).length !== 2)
  throw new Error('Native provider activity seam changed')
const activityExpected = headersExpected.replace(
  activityBefore,
  `    /// Whether this owner has accepted work that has not settled yet.
    pub fn has_active_work(&self) -> bool {
        self.tasks.len() > 0
    }
${activityBefore}`
)
let expected = activityExpected
for (const [before, after] of [
  [
    '    secret_host: Option<Arc<ProviderSecretHost>>,',
    '    secret_host: Option<Arc<ProviderSecretHost>>,\n    connection_host: Option<Arc<ProviderConnectionHost>>,'
  ],
  [
    '    secret_host: Option<Key<ProviderSecretHost>>,',
    '    secret_host: Option<Key<ProviderSecretHost>>,\n    connection_host: Option<Key<ProviderConnectionHost>>,'
  ],
  ['        Self::keyed(names, true, true)', '        Self::with_connection_host(names)'],
  [
    `    fn keyed(names: &Names<'_>, secret_host: bool, lifecycle: bool) -> rutis::Result<Self> {`,
    `    /// The embedding host supplies ProviderConnectionHost and ProviderSecretHost.
    pub fn with_connection_host(names: &Names<'_>) -> rutis::Result<Self> {
        Self::keyed_with_connection_host(names, true, true, true)
    }
    fn keyed(names: &Names<'_>, secret_host: bool, lifecycle: bool) -> rutis::Result<Self> {
        Self::keyed_with_connection_host(names, secret_host, lifecycle, false)
    }
    fn keyed_with_connection_host(names: &Names<'_>, secret_host: bool, lifecycle: bool, connection_host: bool) -> rutis::Result<Self> {`
  ],
  [
    '            secret_host: secret_host.then(|| names.key()).transpose()?,',
    '            secret_host: secret_host.then(|| names.key()).transpose()?,\n            connection_host: connection_host.then(|| names.key()).transpose()?,'
  ],
  [
    '        keys.extend(self.secret_host.as_ref().map(Key::erase));',
    '        keys.extend(self.secret_host.as_ref().map(Key::erase));\n        keys.extend(self.connection_host.as_ref().map(Key::erase));'
  ],
  [
    '            let host = ctx.require_at(&self.host)?;',
    `            let connection_host = self.connection_host.as_ref()
                .map(|key| ctx.require_at(key)).transpose()?;
            let host = ctx.require_at(&self.host)?;`
  ],
  [
    '                    secret_host,',
    '                    secret_host,\n                    connection_host,'
  ],
  [
    `            return Ok(Resolution {
                connection: ResolvedModelConnection {
                    connection: ModelConnection::Http(connection),
                    failure_policy: None,
                    recovery: None,
                },
                protocol,
                realtime,
            });`,
    `            let mut resolved = ResolvedModelConnection {
                connection: ModelConnection::Http(connection),
                failure_policy: None,
                recovery: None,
            };
            if let Some(host) = &self.connection_host {
                let reference = match &record.credential {
                    Some(StaticCredential::Reference { reference }) => Some(reference.clone()),
                    _ => None,
                };
                resolved = host.0.prepare(
                    provider_id.to_owned(), model_id.to_owned(), reference, resolved, cancel.clone()
                ).await?;
                self.check(cancel)?;
            }
            return Ok(Resolution { connection: resolved, protocol, realtime });`
  ]
]) {
  if (expected.split(before).length !== 2)
    throw new Error('Native provider connection host seam changed')
  expected = expected.replace(before, after)
}
expected +=
  '\n' + (await readFile(path.join(root, 'resources/dim-sdk/provider-connection-host.rs'), 'utf8'))
const beforeAzureEndpoints = expected
for (const [before, after] of [
  [
    '            || url.password().is_some()\n            || url.query().is_some()\n            || url.fragment().is_some()',
    '            || url.password().is_some()\n            || (url.query().is_some() && record.driver_kind != "azure-openai")\n            || url.fragment().is_some()'
  ],
  [
    '                || url.path().trim_end_matches(\'/\') != "/openai")',
    '                || !drivers::valid_azure_endpoint(&url))'
  ]
]) {
  if (expected.split(before).length !== 2) throw new Error('Native Azure endpoint seam changed')
  expected = expected.replace(before, after)
}
const current = await readFile(path.join(directory, filename), 'utf8')
if (
  current !== original &&
  current !== assembled &&
  current !== headersExpected &&
  current !== activityExpected &&
  current !== beforeAzureEndpoints &&
  current !== expected
)
  throw new Error('Pinned dim provider source has unexpected changes')
const assemblyFile = 'crates/dim-agent-runtime/src/assembly.rs'
const secretsFile = 'crates/dim-app-server/src/provider/secrets.rs'
const servicesFile = 'crates/dim-app-server/src/lib.rs'
const recordsFile = 'crates/dim-app-server/src/agent_records.rs'
const ownedFilesFile = 'crates/dim-app-server/src/storage/files.rs'
const agentsFile = 'crates/dim-app-server/src/agents.rs'
const sessionStoreFile = 'crates/dim-app-server/src/storage/timeline.rs'
const storageExportsFile = 'crates/dim-app-server/src/storage/mod.rs'
const desktopSeamFiles = [
  ['crates/dim-app-server/src/transport.rs', patchDesktopRuntimeTransport],
  ['crates/dim-app-server/src/storage/sqlite.rs', patchDesktopHistoryStorage],
  ['crates/dim-app-server/src/storage/catalog.rs', patchDesktopVisibilityCatalog],
  ['crates/dim-app-server/src/storage/export.rs', patchDesktopVisibilityExport]
]
const mcpFile = 'crates/dim-app-server/src/mcp.rs'
const temporaryMcpFile = 'crates/dim-app-server/src/mcp/temporary.rs'
const titleFile = 'crates/dim-session-title/src/lib.rs'
const decisionFile = 'vendor/aimux/aimux-providers/src/jev.rs'
const commandFile = 'crates/dim-agent-capabilities/src/host_platform.rs'
const digest = (content) => createHash('sha256').update(content).digest('hex')
const googleOptionsFile = 'vendor/aimux/aimux-providers/src/google/language_model_options.rs'
const googleOptionsOriginal = git(['show', `HEAD:${googleOptionsFile}`]) + '\n'
const googleLevels = 'Some("minimal" | "low" | "medium" | "high")'
if (googleOptionsOriginal.split(googleLevels).length !== 2)
  throw new Error('Native Google thinking level validation seam changed')
const googleOptionsExpected = googleOptionsOriginal.replace(
  googleLevels,
  'Some("minimal" | "low" | "medium" | "high" | "xhigh")'
)
const googleOptionsCurrent = await readFile(path.join(directory, googleOptionsFile), 'utf8')
if (googleOptionsCurrent !== googleOptionsOriginal && googleOptionsCurrent !== googleOptionsExpected)
  throw new Error('Pinned native Google options have unexpected changes')
if (googleOptionsCurrent !== googleOptionsExpected)
  await writeFile(path.join(directory, googleOptionsFile), googleOptionsExpected)
const usageFile = 'crates/dim-agent-capabilities/src/context_usage/sources.rs'
const usageOriginal = git(['show', `HEAD:${usageFile}`]) + '\n'
const usageRecovery = '(Some(Configuration::Unavailable { .. }), Ok(_)) => {'
const usageChange = `                if matches!(previous, Some(Configuration::Ready { .. })) {
                    return Err(fault("context contribution algorithm changed"));
                }
`
if (usageOriginal.split(usageRecovery).length !== 2 || usageOriginal.split(usageChange).length !== 2)
  throw new Error('Native context usage rebuild seam changed')
const usageExpected = usageOriginal
  .replace(
    usageRecovery,
    '(Some(Configuration::Unavailable { .. } | Configuration::Unsupported { .. }), Ok(_)) => {'
  )
  .replace(usageChange, '')
const usageCurrent = await readFile(path.join(directory, usageFile), 'utf8')
if (usageCurrent !== usageOriginal && usageCurrent !== usageExpected)
  throw new Error('Pinned native context usage has unexpected changes')
if (usageCurrent !== usageExpected) await writeFile(path.join(directory, usageFile), usageExpected)
const historyFile = 'crates/dim-agent-capabilities/src/history.rs'
const historyOriginal = git(['show', `HEAD:${historyFile}`]) + '\n'
const historyBefore = '            EventKind::ModelStart(data) => {'
if (historyOriginal.split(historyBefore).length !== 2)
  throw new Error('Native historical context extension seam changed')
const historyExpected =
  historyOriginal.replace('"dim/context-projection/v4"', '"deepchat/context-projection/v1"').replace(
    historyBefore,
    `            EventKind::Extension(extension)
                if extension.key() == "history-import/messages" && extension.context_render() => {
                if output_open || !open_tools.is_empty() {
                    return Err("Historical context cannot interrupt a model/tool group".into());
                }
                for (index, message) in imported_messages(extension)?.into_iter().enumerate() {
                    history.push(entry(
                        format!("{}:{index}", event.id), Arc::new(message), false, baseline.clone(),
                    ));
                }
            }
${historyBefore}`
  ) +
  '\n' +
  (await readFile(path.join(root, 'resources/dim-sdk/imported-history.rs'), 'utf8'))
const historyCurrent = await readFile(path.join(directory, historyFile), 'utf8')
if (historyCurrent !== historyOriginal && historyCurrent !== historyExpected)
  throw new Error('Pinned native historical context has unexpected changes')
if (historyCurrent !== historyExpected)
  await writeFile(path.join(directory, historyFile), historyExpected)
const commandOriginal = git(['show', `HEAD:${commandFile}`]) + '\n'
const commandBefore =
  '        command\n            .args(&spec.args)\n            .current_dir(&spec.cwd)'
if (commandOriginal.split(commandBefore).length !== 2)
  throw new Error('Native command argument seam changed')
const commandArguments = await readFile(
  path.join(root, 'resources/dim-sdk/windows-command-arguments.rs'),
  'utf8'
)
const commandExpected = commandOriginal.replace(
  commandBefore,
  commandArguments + '        command\n            .current_dir(&spec.cwd)'
)
const commandCurrent = await readFile(path.join(directory, commandFile), 'utf8')
if (commandCurrent !== commandOriginal && commandCurrent !== commandExpected)
  throw new Error('Pinned native command argument handling has unexpected changes')
if (commandCurrent !== commandExpected)
  await writeFile(path.join(directory, commandFile), commandExpected)
const cliFile = 'crates/dim-app-server/src/cli.rs'
const executionDefaultsFile = 'crates/dim-agent-capabilities/src/defaults.rs'
const azureDriversFile = 'crates/dim-app-server/src/provider/drivers.rs'
const aimuxDriverFile = 'crates/dim-agent-aimux/src/driver.rs'
const waitFile = 'crates/dim-agent-capabilities/src/wait.rs'
const waitOriginal = git(['show', `HEAD:${waitFile}`]) + '\n'
let waitExpected = waitOriginal
for (const [before, after] of [
  [
    'const DEFAULT_TIMEOUT_MS: u64 = 300_000;',
    'const DEFAULT_TIMEOUT_MS: u64 = 300_000;\nconst MAX_TIMEOUT_MS: u64 = 3_600_000;'
  ],
  ['"maximum": DEFAULT_TIMEOUT_MS', '"maximum": MAX_TIMEOUT_MS'],
  [
    '"Wait timeout in milliseconds, from 1 through 300000 inclusive. Default: 300000. This limits the wait call, not the background task."',
    'format!("Wait timeout in milliseconds, from 1 through {MAX_TIMEOUT_MS} inclusive. Default: {DEFAULT_TIMEOUT_MS}. This limits the wait call, not the background task.")'
  ],
  ['ms <= DEFAULT_TIMEOUT_MS as f64', 'ms <= MAX_TIMEOUT_MS as f64'],
  ['ms > DEFAULT_TIMEOUT_MS as f64', 'ms > MAX_TIMEOUT_MS as f64'],
  ['equal to {DEFAULT_TIMEOUT_MS}.', 'equal to {MAX_TIMEOUT_MS}.']
]) {
  if (waitExpected.split(before).length !== 2) throw new Error('Native wait timeout seam changed')
  waitExpected = waitExpected.replace(before, after)
}
const waitCurrent = await readFile(path.join(directory, waitFile), 'utf8')
if (waitCurrent !== waitOriginal && waitCurrent !== waitExpected)
  throw new Error('Pinned native wait source has unexpected changes')
if (waitCurrent !== waitExpected) await writeFile(path.join(directory, waitFile), waitExpected)
const agentLoopFile = 'crates/dim-agent-capabilities/src/agent_loop.rs'
const inputQueueFile = 'crates/dim-agent-capabilities/src/input_queue.rs'
const inputQueueRecoveryFile = 'crates/dim-agent-capabilities/src/input_queue/recovery.rs'
const inputFlowTestsFile = 'crates/dim-agent-capabilities/tests/input_flow.rs'
const codeModeFile = 'crates/dim-codemode/src/branch.rs'
git([
  'diff',
  '--exit-code',
  '--',
  '.',
  `:!${filename}`,
  `:!${cliFile}`,
  `:!${executionDefaultsFile}`,
  `:!${azureDriversFile}`,
  `:!${aimuxDriverFile}`,
  `:!${assemblyFile}`,
  `:!${secretsFile}`,
  `:!${servicesFile}`,
  `:!${recordsFile}`,
  `:!${ownedFilesFile}`,
  `:!${agentsFile}`,
  `:!${sessionStoreFile}`,
  `:!${storageExportsFile}`,
  ...desktopSeamFiles.map(([filename]) => `:!${filename}`),
  `:!${mcpFile}`,
  `:!${temporaryMcpFile}`,
  `:!${titleFile}`,
  `:!${decisionFile}`,
  `:!${commandFile}`,
  `:!${historyFile}`,
  `:!${googleOptionsFile}`,
  `:!${usageFile}`,
  `:!${waitFile}`,
  `:!${agentLoopFile}`,
  `:!${inputQueueFile}`,
  `:!${inputQueueRecoveryFile}`,
  `:!${inputFlowTestsFile}`,
  `:!${codeModeFile}`
])
if (current !== expected) await writeFile(path.join(directory, filename), expected)
const assemblyOriginal = git(['show', `HEAD:${assemblyFile}`]) + '\n'
const assemblyNeedle = `    /// Provides a host-configured value under its Session name in every`
const replacementMethod = `    /// Replaces one Session host with an explicit per-Session factory, or
    /// provides it when absent. Assembly only; active Sessions are unchanged.
    pub fn replace_session_host<T: ?Sized + Send + Sync + 'static>(
        &mut self,
        make: impl Fn(&SessionIdentity) -> Arc<T> + Send + Sync + 'static,
    ) -> &mut Self {
        let name = crate::names::name_of::<T>();
        let provide: Provide = Arc::new(move |ctx, scope| {
            let identity = ctx.require_at(&scope.key::<SessionIdentity>())?;
            ctx.provide_at::<T>(scope.key::<T>(), make(&identity))?;
            Ok(())
        });
        if let Some(index) = self.assembly.value_names.iter().position(|existing| existing == &name) {
            self.assembly.values[index] = provide;
        } else {
            self.assembly.value_names.push(name);
            self.assembly.values.push(provide);
        }
        self
    }
`
if (assemblyOriginal.split(assemblyNeedle).length !== 2)
  throw new Error('Native Session host-value assembly seam changed')
const assemblyExpected = assemblyOriginal.replace(
  assemblyNeedle,
  replacementMethod + assemblyNeedle
)
const assemblyCurrent = await readFile(path.join(directory, assemblyFile), 'utf8')
if (assemblyCurrent !== assemblyOriginal && assemblyCurrent !== assemblyExpected)
  throw new Error('Pinned dim assembly source has unexpected changes')
if (assemblyCurrent !== assemblyExpected)
  await writeFile(path.join(directory, assemblyFile), assemblyExpected)
const secretsOriginal = git(['show', `HEAD:${secretsFile}`]) + '\n'
const secretsNeedle = 'if *auth == StaticAuth::Anonymous {'
if (secretsOriginal.split(secretsNeedle).length !== 2)
  throw new Error('Native anonymous reference extension seam changed')
const secretsExpected = secretsOriginal.replace(
  secretsNeedle,
  'if *auth == StaticAuth::Anonymous && credential.is_none() {'
)
const secretsCurrent = await readFile(path.join(directory, secretsFile), 'utf8')
if (secretsCurrent !== secretsOriginal && secretsCurrent !== secretsExpected)
  throw new Error('Pinned dim secret source has unexpected changes')
if (secretsCurrent !== secretsExpected)
  await writeFile(path.join(directory, secretsFile), secretsExpected)
const servicesOriginal = git(['show', `HEAD:${servicesFile}`]) + '\n'
const indexImport = 'use agents::{AgentIndex, AgentsPlugin};'
const indexExport = 'pub use agents::{SessionDeleted, SessionPermissions, SessionRef, SessionsError};'
if (
  servicesOriginal.split(indexImport).length !== 2 ||
  servicesOriginal.split(indexExport).length !== 2
)
  throw new Error('Native session activity export seam changed')
const servicesPrevious = servicesOriginal
  .replace(indexImport, 'use agents::AgentsPlugin;')
  .replace(
    indexExport,
    'pub use agents::{AgentIndex, SessionDeleted, SessionPermissions, SessionRef, SessionsError};'
  )
const servicesWithRecords = servicesPrevious.replace(
  'pub use agents::{AgentIndex, SessionDeleted, SessionPermissions, SessionRef, SessionsError};',
  'pub use agent_records::{AgentRecord, AgentRecords, SessionOwner};\n' +
    'pub use agents::{AgentIndex, SessionDeleted, SessionPermissions, SessionRef, SessionsError};'
)
let servicesExpected = servicesWithRecords
for (const [before, after] of [
  [
    '    pub platform_home: Option<PathBuf>,',
    `    pub platform_home: Option<PathBuf>,
    /// Whether the native Skill catalog and its automatic session parts are enabled.
    pub automatic_skills: bool,`
  ],
  [
    '            platform_home: None,',
    '            platform_home: None,\n            automatic_skills: true,'
  ],
  [
    `        rows.push(register_part(&mut builtins, builder.catalog(), |names| {
            Ok(Box::new(skills_management::SkillsCatalogPlugin::new(
                names,
            )?))
        })?);`,
    `        if config.automatic_skills {
            rows.push(register_part(&mut builtins, builder.catalog(), |names| {
                Ok(Box::new(skills_management::SkillsCatalogPlugin::new(names)?))
            })?);
        }`
  ]
]) {
  if (servicesExpected.split(before).length !== 2)
    throw new Error('Native Skill catalog seam changed')
  servicesExpected = servicesExpected.replace(before, after)
}
const servicesWithSkills = servicesExpected
servicesExpected = patchDesktopRuntimeExports(servicesWithSkills)
const servicesCurrent = await readFile(path.join(directory, servicesFile), 'utf8')
if (
  servicesCurrent !== servicesOriginal &&
  servicesCurrent !== servicesPrevious &&
  servicesCurrent !== servicesWithRecords &&
  servicesCurrent !== servicesWithSkills &&
  digest(servicesCurrent) !== 'a1faaf4434a247e488651c25819368ebe90e3b1a26c0934e39ecd39aff894c27' &&
  servicesCurrent !== servicesExpected
)
  throw new Error('Pinned dim service exports have unexpected changes')
if (servicesCurrent !== servicesExpected)
  await writeFile(path.join(directory, servicesFile), servicesExpected)
const recordsOriginal = git(['show', `HEAD:${recordsFile}`]) + '\n'
let recordsExpected = recordsOriginal
for (const name of ['AgentRecord', 'AgentRecords', 'SessionOwner']) {
  const before = `pub(crate) struct ${name}${name === 'AgentRecords' ? '(' : ' {'}`
  if (recordsOriginal.split(before).length !== 2)
    throw new Error('Native ownership API export seam changed')
  recordsExpected = recordsExpected.replace(before, before.replace('pub(crate)', 'pub'))
}
const recordsCurrent = await readFile(path.join(directory, recordsFile), 'utf8')
if (recordsCurrent !== recordsOriginal && recordsCurrent !== recordsExpected)
  throw new Error('Pinned dim ownership exports have unexpected changes')
if (recordsCurrent !== recordsExpected)
  await writeFile(path.join(directory, recordsFile), recordsExpected)
const filePatches = []
for (const [filename, extensions] of [
  [ownedFilesFile, ['session-files-adopt.rs', 'session-files-relocate.rs']],
  [
    sessionStoreFile,
    ['session-store-adopt.rs', 'session-store-relocate.rs']
  ]
]) {
  const original = git(['show', `HEAD:${filename}`]) + '\n'
  let expected = original
  const accepted = [original]
  for (const extension of extensions) {
    expected += '\n' + (await readFile(path.join(root, 'resources/dim-sdk', extension), 'utf8'))
    accepted.push(expected)
  }
  if (filename === sessionStoreFile) {
    expected = patchDesktopForkStore(original) + expected.slice(original.length)
    for (const extension of [
      'desktop-history-store.rs',
      'desktop-fork-store.rs',
      'desktop-history-visibility.rs'
    ]) {
      expected += '\n' + (await readFile(path.join(root, 'resources/dim-sdk', extension), 'utf8'))
    }
    accepted.push(expected)
    expected += '\n' + (await readFile(path.join(root, 'resources/dim-sdk/desktop-workspace-projects.rs'), 'utf8'))
    accepted.push(expected)
  }
  const current = await readFile(path.join(directory, filename), 'utf8')
  if (!accepted.includes(current))
    throw new Error('Pinned native file owner has unexpected changes')
  if (current !== expected) await writeFile(path.join(directory, filename), expected)
  filePatches.push({ path: filename, sha256: createHash('sha256').update(expected).digest('hex') })
}
for (const [filename, patch] of desktopSeamFiles) {
  const original = git(['show', `HEAD:${filename}`]) + '\n'
  const expected = patch(original)
  const file = path.join(directory, filename)
  const current = await readFile(file, 'utf8')
  const previousTransport =
    filename === 'crates/dim-app-server/src/transport.rs' &&
    digest(current) === 'e7e02f7127694f150a7b51205a41bf5086c5123001bfd7c6b8685c0abdb7cc1f'
  if (current !== original && current !== expected && !previousTransport)
    throw new Error(`Pinned desktop runtime source has unexpected changes: ${filename}`)
  if (current !== expected) await writeFile(file, expected)
  filePatches.push({ path: filename, sha256: digest(expected) })
}
const agentsOriginal = git(['show', `HEAD:${agentsFile}`]) + '\n'
const agentsExpected =
  patchDesktopForkAgents(agentsOriginal) +
  '\n' + (await readFile(path.join(root, 'resources/dim-sdk/desktop-fork-agents.rs'), 'utf8'))
const agentsCurrent = await readFile(path.join(directory, agentsFile), 'utf8')
if (agentsCurrent !== agentsOriginal && agentsCurrent !== agentsExpected)
  throw new Error('Pinned native agent fork has unexpected changes')
if (agentsCurrent !== agentsExpected)
  await writeFile(path.join(directory, agentsFile), agentsExpected)
filePatches.push({ path: agentsFile, sha256: digest(agentsExpected) })
const storageExportsOriginal = git(['show', `HEAD:${storageExportsFile}`]) + '\n'
const storageExportsExpected =
  storageExportsOriginal +
  '\npub use timeline::{DesktopHistoryBinding, DesktopHistoryIntent, DesktopHistoryReplacement, DesktopHistoryState};\n'
const storageExportsCurrent = await readFile(path.join(directory, storageExportsFile), 'utf8')
if (storageExportsCurrent !== storageExportsOriginal && storageExportsCurrent !== storageExportsExpected)
  throw new Error('Pinned native storage exports have unexpected changes')
if (storageExportsCurrent !== storageExportsExpected)
  await writeFile(path.join(directory, storageExportsFile), storageExportsExpected)
filePatches.push({ path: storageExportsFile, sha256: digest(storageExportsExpected) })
const mcpOriginal = git(['show', `HEAD:${temporaryMcpFile}`]) + '\n'
let mcpExpected = mcpOriginal
for (const [before, after] of [
  [
    'servers: input.servers.clone(), tools, lifecycle, ready, changed: changed.clone()',
    'servers: input.servers.clone(), tools, lifecycle, ready, changed: changed.clone(), initial: false'
  ],
  ['    changed: Arc<Notify>,\n}', '    changed: Arc<Notify>,\n    initial: bool,\n}'],
  [
    '            let (ready, changed, ctx, session) = (',
    `            let initial = if self.initial {
                let lists = try_join_all(connections.iter().map(|(_, connection)| connection.tools(&stop)))
                    .await.map_err(|_| ErrorKind::PluginFailed("Initial MCP catalogue is unavailable".into()))?;
                publish_binding(ctx, self.session, &prefix, &connections, &lists, &sets, &stop)
                    .map_err(|_| ErrorKind::PluginFailed("Initial MCP catalogue publication failed".into()))?;
                Some(lists)
            } else { None };
            let (ready, changed, ctx, session) = (`
  ],
  [
    '                    let mut previous = None;',
    '                    let mut previous = initial;'
  ],
  [
    `                        let next = connections.iter().zip(&lists).map(|((id,connection),tools)| Arc::new(ToolSourceSet {
                            key: format!("{prefix}:{id}"), version: uuid::Uuid::new_v4().to_string(),
                            tools: tools.iter().map(|tool| contribution(id,tool,connection.clone(),stop.clone())).collect(),
                        })).collect();
                        *sets.lock().unwrap() = next;
                        ctx.emit(ToolProviderChanged { name: tool_provider_changes(session) }).map_err(|_| failed())?;`,
    '                        publish_binding(&ctx, session, &prefix, &connections, &lists, &sets, &stop)?;'
  ]
]) {
  if (mcpExpected.split(before).length !== 2)
    throw new Error('Native MCP owner factory seam changed')
  mcpExpected = mcpExpected.replace(before, after)
}
mcpExpected +=
  '\n' + (await readFile(path.join(root, 'resources/dim-sdk/mcp-initial-binding.rs'), 'utf8'))
const mcpExportsOriginal = git(['show', `HEAD:${mcpFile}`]) + '\n'
const mcpExportsExpected = mcpExportsOriginal + '\npub use temporary::mount_initial_binding;\n'
const mcpPatches = []
for (const [filename, original, expected] of [
  [temporaryMcpFile, mcpOriginal, mcpExpected],
  [mcpFile, mcpExportsOriginal, mcpExportsExpected]
]) {
  const current = await readFile(path.join(directory, filename), 'utf8')
  if (current !== original && current !== expected)
    throw new Error('Pinned native MCP owner has unexpected changes')
  if (current !== expected) await writeFile(path.join(directory, filename), expected)
  mcpPatches.push({ path: filename, sha256: createHash('sha256').update(expected).digest('hex') })
}
const titleOriginal = git(['show', `HEAD:${titleFile}`]) + '\n'
let titleExpected = titleOriginal
for (const [before, after] of [
  [
    '    builder.plugin(|names| Ok(Box::new(SessionTitlePlugin::new(names)?)));',
    `    dim_agent_runtime::names::register::<TitleModelHost>(builder.catalog_mut(), Some(dim_agent_runtime::SESSION_GROUP));
    builder.session_value(Arc::new(TitleModelHost(Arc::new(NoTitleModelPreference))));
    builder.plugin(|names| Ok(Box::new(SessionTitlePlugin::new(names)?)));`
  ],
  [
    '    auxiliary: Key<AuxiliaryModelHost>,',
    '    auxiliary: Key<AuxiliaryModelHost>,\n    preference: Key<TitleModelHost>,'
  ],
  [
    '            auxiliary: names.key()?,',
    '            auxiliary: names.key()?,\n            preference: names.key()?,'
  ],
  [
    '            self.auxiliary.erase(),',
    '            self.auxiliary.erase(),\n            self.preference.erase(),'
  ],
  [
    '                auxiliary: ctx.require_at(&self.auxiliary)?,',
    '                auxiliary: ctx.require_at(&self.auxiliary)?,\n                preference: ctx.require_at(&self.preference)?,'
  ],
  [
    '    auxiliary: Arc<AuxiliaryModelHost>,',
    '    auxiliary: Arc<AuxiliaryModelHost>,\n    preference: Arc<TitleModelHost>,'
  ],
  [
    '    ) -> Result<String, ()> {\n        if cancel.is_cancelled() {',
    `    ) -> Result<String, ()> {
        let explicit = match explicit {
            Some(model) => Some(model),
            None => self.preference.0.model(cancel.clone()).await.map_err(|_| ())?,
        };
        if cancel.is_cancelled() {`
  ]
]) {
  if (titleExpected.split(before).length !== 2)
    throw new Error('Native title preference seam changed')
  titleExpected = titleExpected.replace(before, after)
}
const titleExtension =
  '\n' + (await readFile(path.join(root, 'resources/dim-sdk/title-model-preference.rs'), 'utf8'))
const titlePrevious = titleExpected + titleExtension
for (const [before, after] of [
  [
    '    preference: Arc<TitleModelHost>,',
    '    preference: Arc<TitleModelHost>,\n    lifecycle: Arc<SessionLifecycle>,'
  ],
  [
    '                preference: ctx.require_at(&self.preference)?,',
    '                preference: ctx.require_at(&self.preference)?,\n                lifecycle: lifecycle.clone(),'
  ],
  [
    '    async fn attempt(&self, sequence: u64, input_id: String, epoch: u64) {',
    `    async fn attempt(&self, sequence: u64, input_id: String, epoch: u64) {
        let Some(_hold) = self.lifecycle.take_hold() else { return; };`
  ]
]) {
  if (titleExpected.split(before).length !== 2)
    throw new Error('Native title activity seam changed')
  titleExpected = titleExpected.replace(before, after)
}
titleExpected += titleExtension
const titleCurrent = await readFile(path.join(directory, titleFile), 'utf8')
if (
  titleCurrent !== titleOriginal &&
  titleCurrent !== titlePrevious &&
  titleCurrent !== titleExpected
)
  throw new Error('Pinned native title preference has unexpected changes')
if (titleCurrent !== titleExpected) await writeFile(path.join(directory, titleFile), titleExpected)
const decisionOriginal = git(['show', `HEAD:${decisionFile}`]) + '\n'
let decisionExpected = decisionOriginal
for (const [before, after] of [
  [
    '    pub probability_source: DecisionProbabilitySource,',
    '    pub probability_source: DecisionProbabilitySource,\n    pub fetch: Option<aimux_provider_utils::fetch::FetchFunction>,'
  ],
  [
    '            probability_source: DecisionProbabilitySource::Native,',
    '            probability_source: DecisionProbabilitySource::Native,\n            fetch: None,'
  ],
  [
    `        let response = aimux_provider_utils::post_json_to_api(
            HttpRequest::new(
                &self.config.endpoint,
                headers.into_iter().collect(),
                options,
            ),`,
    `        let mut request = HttpRequest::new(
            &self.config.endpoint,
            headers.into_iter().collect(),
            options,
        );
        request.fetch = self.config.fetch.clone();
        let response = aimux_provider_utils::post_json_to_api(
            request,`
  ]
]) {
  if (decisionExpected.split(before).length !== 2)
    throw new Error('Native Jev transport injection seam changed')
  decisionExpected = decisionExpected.replace(before, after)
}
const decisionCurrent = await readFile(path.join(directory, decisionFile), 'utf8')
if (decisionCurrent !== decisionOriginal && decisionCurrent !== decisionExpected)
  throw new Error('Pinned native Jev transport has unexpected changes')
if (decisionCurrent !== decisionExpected)
  await writeFile(path.join(directory, decisionFile), decisionExpected)

const cliOriginal = git(['show', `HEAD:${cliFile}`]) + '\n'
let cliExpected = cliOriginal
for (const [before, after] of [
  [
    '    let argv: Vec<String> = args.into_iter().collect();',
    `    let mut parent_stdin = false;
    let argv: Vec<String> = args.into_iter().filter(|arg| {
        if arg == "--deepchat-parent-stdin" {
            parent_stdin = true;
            false
        } else {
            true
        }
    }).collect();`
  ],
  [
    '        tokio::pin!(join);',
    `        tokio::pin!(join);
        let parent_closed = async {
            if !parent_stdin { return std::future::pending::<()>().await; }
            let (closed, wait) = tokio::sync::oneshot::channel();
            // Keep blocking stdin outside the runtime so normal shutdown never waits for EOF.
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
                let _ = closed.send(());
            });
            let _ = wait.await;
        };`
  ],
  [
    '            result = &mut join => result,',
    '            result = &mut join => result,\n            _ = parent_closed => { shutdown.cancel(); join.await },'
  ]
]) {
  if (cliExpected.split(before).length !== 2) throw new Error('Native parent lifetime seam changed')
  cliExpected = cliExpected.replace(before, after)
}
const cliWithParentLifetime = cliExpected
for (const [before, after] of [
  [
    '            "--no-ws" => config.websocket_address = None,',
    `            "--no-ws" => config.websocket_address = None,
            "--deepchat-no-automatic-skills" => config.automatic_skills = false,`
  ],
  [
    `            defaults::install_local_execution(
                &mut builder,`,
    `            defaults::install_local_execution_with_skills(
                &mut builder,`
  ],
  [
    `                dim_agent_capabilities::timeline_tree::BranchToolConfig::default(),
            );`,
    `                dim_agent_capabilities::timeline_tree::BranchToolConfig::default(),
                config.automatic_skills,
            );`
  ]
]) {
  if (cliExpected.split(before).length !== 2)
    throw new Error('Native desktop Skill switch seam changed')
  cliExpected = cliExpected.replace(before, after)
}
const cliCurrent = await readFile(path.join(directory, cliFile), 'utf8')
if (
  cliCurrent !== cliOriginal &&
  cliCurrent !== cliWithParentLifetime &&
  cliCurrent !== cliExpected
)
  throw new Error('Pinned native CLI has unexpected changes')
if (cliCurrent !== cliExpected) await writeFile(path.join(directory, cliFile), cliExpected)

const executionDefaultsOriginal = git(['show', `HEAD:${executionDefaultsFile}`]) + '\n'
const executionDefaultsSeam = `    install_with_prompt_capability_and_branch(builder, model, true, branch_text);
    crate::workspace_tools::install(builder, workspace);`
const executionDefaultsEnd = `    crate::skills::install(builder);
}

/// Installs ContextCompaction`
if (
  executionDefaultsOriginal.split(executionDefaultsSeam).length !== 2 ||
  executionDefaultsOriginal.split(executionDefaultsEnd).length !== 2
)
  throw new Error('Native Skill session part seam changed')
const executionDefaultsExpected = executionDefaultsOriginal
  .replace(
    executionDefaultsSeam,
    `    install_local_execution_with_skills(builder, model, workspace, branch_text, true);
}

/// Lets a product host opt out of automatic Skill discovery and prompt injection.
pub fn install_local_execution_with_skills(
    builder: &mut AgentBuilder,
    model: fn(&Names<'_>) -> Result<ModelProviderPlugin, Error>,
    workspace: crate::workspace_tools::WorkspaceToolsConfig,
    branch_text: BranchToolConfig,
    automatic_skills: bool,
) {
${executionDefaultsSeam}`
  )
  .replace(
    executionDefaultsEnd,
    `    if automatic_skills {
        crate::skills::install(builder);
    }
}

/// Installs ContextCompaction`
  )
const executionDefaultsCurrent = await readFile(path.join(directory, executionDefaultsFile), 'utf8')
if (
  executionDefaultsCurrent !== executionDefaultsOriginal &&
  executionDefaultsCurrent !== executionDefaultsExpected
)
  throw new Error('Pinned native execution defaults have unexpected changes')
if (executionDefaultsCurrent !== executionDefaultsExpected)
  await writeFile(path.join(directory, executionDefaultsFile), executionDefaultsExpected)

const endpointPatches = []
for (const [file, before, after] of [
  [
    azureDriversFile,
    '        format!("{base}/v1")',
    `        let mut url = reqwest::Url::parse(base).expect("validated Azure endpoint");
        if url.path().trim_end_matches('/') == "/openai" {
            url.set_path("/openai/v1");
        }
        url.to_string()`
  ],
  [
    aimuxDriverFile,
    '    if base_url.ends_with("/v1") {',
    `    if let Some(base) = base_url.strip_suffix("/messages") {
        base.to_owned()
    } else if base_url.ends_with("/v1") {`
  ]
]) {
  const original = git(['show', `HEAD:${file}`]) + '\n'
  if (original.split(before).length !== 2) throw new Error('Native endpoint routing seam changed')
  let expected = original.replace(before, after)
  if (file === azureDriversFile) {
    expected += `
// Provider owns the endpoint allowlist; the transport carries only its API-version query.
pub(super) fn valid_azure_endpoint(url: &reqwest::Url) -> bool {
    let path = url.path().trim_end_matches('/');
    let valid_component = |value: &str| {
        !value.is_empty() && value.len() <= 128 && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
        }) && !matches!(value, "." | "..")
    };
    if path != "/openai" && !path.strip_prefix("/openai/deployments/").is_some_and(valid_component) {
        return false;
    }
    let mut query = url.query_pairs();
    match query.next() {
        None => url.query().is_none(),
        Some((name, value)) => name == "api-version" && valid_component(&value) && query.next().is_none(),
    }
}
`
  }
  const current = await readFile(path.join(directory, file), 'utf8')
  if (current !== original && current !== expected)
    throw new Error('Pinned native endpoint driver has unexpected changes')
  if (current !== expected) await writeFile(path.join(directory, file), expected)
  endpointPatches.push({ path: file, sha256: digest(expected) })
}

const agentLoopOriginal = git(['show', `HEAD:${agentLoopFile}`]) + '\n'
let agentLoopExpected = agentLoopOriginal
for (const [before, after] of [
  [
    `        Ok(Some(interrupt.sequence))
    }
    /// Starts a turn when idle and an applied input drives one; nothing`,
    `        Ok(Some(interrupt.sequence))
    }
    /// Retracts an applied input before any turn claims or consumes it.
    pub fn cancel_applied_input(&self, input_id: &str) -> Result<Option<u64>> {
        let _slot = self.turn.lock().unwrap();
        if self.claimed.lock().unwrap().contains(input_id) {
            return Ok(None);
        }
        let mut pending = self.pending.lock().unwrap();
        let Some(index) = pending.iter().position(|input| input.id == input_id) else {
            return Ok(None);
        };
        let deleted = self.timeline.append(
            EventKind::InputDeleted(InputDeletedData {
                input_id: input_id.to_owned(),
            })
            .into(),
        )?;
        pending.remove(index);
        Ok(Some(deleted.sequence))
    }
    /// Waits until the branch dispatcher has delivered events through \`sequence\`.
    pub async fn wait_dispatched(&self, sequence: u64) -> Result<()> {
        let mut watch = self.dispatcher.watch();
        loop {
            if self.dispatcher.sequence() >= sequence {
                return Ok(());
            }
            if let Some(error) = self.dispatcher.failure() {
                return Err(error);
            }
            tokio::select! {
                _ = self.lifecycle.cancelled() => {
                    return Err(AgentError::Cancelled(
                        "Branch closed while waiting for dispatch".into(),
                    ));
                }
                changed = watch.changed() => {
                    if changed.is_err() {
                        return Err(AgentError::Cancelled("Dispatcher closed".into()));
                    }
                }
            }
        }
    }
    /// Starts a turn when idle and an applied input drives one; nothing`
  ],
  [
    `            EventKind::TurnStart(data) => {
                let turn = slot
                    .as_mut()
                    .filter(|turn| {
                        turn.id == data.turn_id && turn.request.is_none() && !turn.ending
                    })
                    .ok_or_else(|| AgentError::fault("Loop", "invalid turn/start"))?;
                turn.open = true;
                let result = self.next_model(turn, None, event.sequence);
                self.publish(&slot);
                return result;
            }`,
    `            EventKind::TurnStart(data) => {
                let turn = slot
                    .as_mut()
                    .filter(|turn| {
                        turn.id == data.turn_id && turn.request.is_none() && !turn.ending
                    })
                    .ok_or_else(|| AgentError::fault("Loop", "invalid turn/start"))?;
                turn.open = true;
                if !self.driven() {
                    let reason = turn
                        .interrupted
                        .clone()
                        .unwrap_or_else(|| "Stopped by submission cancel".into());
                    let result = self.end(turn, TurnOutcome::Cancelled { reason });
                    self.publish(&slot);
                    return result;
                }
                let result = self.next_model(turn, None, event.sequence);
                self.publish(&slot);
                return result;
            }`
  ],
  [
    `                                    conditions: vec![
                                        equal("kind", "input/consumed".into()),
                                        related("data.input_id", "data.input_id"),
                                    ],`,
    `                                    conditions: vec![
                                        QueryFilter::In {
                                            value: QueryOperand::Field { path: "kind".into() },
                                            values: vec![
                                                "input/consumed".into(),
                                                "input/deleted".into(),
                                            ],
                                        },
                                        related("data.input_id", "data.input_id"),
                                    ],`
  ],
  [
    `            EventKind::InputConsumed(data) => {
                self.pending
                    .lock()
                    .unwrap()
                    .retain(|input| input.id != data.input_id);
                self.claimed.lock().unwrap().remove(&data.input_id);
                return Ok(());
            }`,
    `            EventKind::InputConsumed(data) => {
                self.pending
                    .lock()
                    .unwrap()
                    .retain(|input| input.id != data.input_id);
                self.claimed.lock().unwrap().remove(&data.input_id);
                return Ok(());
            }
            EventKind::InputDeleted(data) => {
                self.pending
                    .lock()
                    .unwrap()
                    .retain(|input| input.id != data.input_id);
                self.claimed.lock().unwrap().remove(&data.input_id);
                return Ok(());
            }`
  ],
  [
    `                        "input/applied",
                        "input/consumed",
                        "stop/interrupt",`,
    `                        "input/applied",
                        "input/consumed",
                        "input/deleted",
                        "stop/interrupt",`
  ]
]) {
  if (agentLoopExpected.split(before).length !== 2)
    throw new Error('Native agent loop applied-input cancel seam changed')
  agentLoopExpected = agentLoopExpected.replace(before, after)
}
const agentLoopCurrent = await readFile(path.join(directory, agentLoopFile), 'utf8')
if (agentLoopCurrent !== agentLoopOriginal && agentLoopCurrent !== agentLoopExpected)
  throw new Error('Pinned native agent loop has unexpected changes')
if (agentLoopCurrent !== agentLoopExpected)
  await writeFile(path.join(directory, agentLoopFile), agentLoopExpected)

const inputQueueOriginal = git(['show', `HEAD:${inputQueueFile}`]) + '\n'
let inputQueueExpected = inputQueueOriginal
for (const [before, after] of [
  [
    `            EventKind::InputConsumed(data) => {
                if let Some(index) = self
                    .entries
                    .iter()
                    .position(|entry| entry.id == data.input_id)
                {
                    let entry = self.entries.remove(index);
                    self.queued -= usize::from(matches!(entry.kind, EntryKind::Input { .. }));
                }
                Vec::new()
            }`,
    `            EventKind::InputConsumed(data) => {
                if let Some(index) = self
                    .entries
                    .iter()
                    .position(|entry| entry.id == data.input_id)
                {
                    let entry = self.entries.remove(index);
                    self.queued -= usize::from(matches!(entry.kind, EntryKind::Input { .. }));
                }
                Vec::new()
            }
            EventKind::InputDeleted(data) => {
                if let Some(index) = self
                    .entries
                    .iter()
                    .position(|entry| entry.id == data.input_id)
                {
                    let entry = self.entries.remove(index);
                    self.queued -= usize::from(matches!(entry.kind, EntryKind::Input { .. }));
                    if self.turn.is_none()
                        && matches!(entry.kind, EntryKind::Input { released: true, .. })
                        && !self.entries.iter().any(|candidate| {
                            matches!(
                                candidate.kind,
                                EntryKind::Input {
                                    released: true,
                                    mode,
                                } if mode != InputMode::Append
                            )
                        })
                    {
                        self.starting = false;
                        if let Some(next) = self.entries.iter().find(|candidate| {
                            matches!(
                                candidate.kind,
                                EntryKind::Input {
                                    mode: InputMode::Queue,
                                    released: false,
                                }
                            )
                        }) {
                            let next_id = next.id.clone();
                            return self.release(&next_id);
                        }
                    }
                }
                Vec::new()
            }`
  ],
  [
    `        if matches!(
            event.kind,
            EventKind::InputApplied(_) | EventKind::InputDeleted(_)
        ) {
            self.publish_ready(&mut self.pending_snapshot.lock().unwrap());
            return Ok(());
        }`,
    `        if matches!(event.kind, EventKind::InputApplied(_)) {
            self.publish_ready(&mut self.pending_snapshot.lock().unwrap());
            return Ok(());
        }
        if matches!(event.kind, EventKind::InputDeleted(_)) {
            self.publish_ready(&mut self.pending_snapshot.lock().unwrap());
        }`
  ]
]) {
  if (inputQueueExpected.split(before).length !== 2)
    throw new Error('Native input queue deleted-input seam changed')
  inputQueueExpected = inputQueueExpected.replace(before, after)
}
const inputQueueWithDeletion = inputQueueExpected
const replaceHeldTailBefore = `    /// Withdraws an input by its \`input_id\` and replies with this queue's`
for (const [before, after] of [
  [
    '    AgentError, Dispatcher, InputSnapshot, Names, Registrations, Result, StateCell, Timeline,',
    `    AgentError, BranchLifecycle, BranchPhase, Dispatcher, InputSnapshot, Names, Registrations,
    Result, StateCell, Timeline,`
  ],
  [
    '    timeline: Arc<Timeline>,',
    `    timeline: Arc<Timeline>,
    dispatcher: Arc<Dispatcher>,
    branch_phase: Arc<BranchLifecycle>,`
  ],
  [
    '    dispatcher: Key<Dispatcher>,',
    '    dispatcher: Key<Dispatcher>,\n    branch_phase: Key<BranchLifecycle>,'
  ],
  [
    '            dispatcher: names.key()?,',
    '            dispatcher: names.key()?,\n            branch_phase: names.key()?,'
  ],
  [
    '        vec![self.timeline.erase(), self.dispatcher.erase()]',
    `        vec![
            self.timeline.erase(),
            self.dispatcher.erase(),
            self.branch_phase.erase(),
        ]`
  ],
  [
    '                timeline,',
    `                timeline,
                dispatcher: dispatcher.clone(),
                branch_phase: ctx.require_at(&self.branch_phase)?,`
  ],
  [
    replaceHeldTailBefore,
    `    /// Replaces the last held queue input in one timeline batch. The host must
    /// check the submission and source row, then wait for dispatch through the
    /// same committed head before calling. A conflict writes nothing.
    pub fn replace_held_tail(
        &self,
        expected_head: u64,
        input_id: &str,
        deletion_id: &str,
        replacement: InputMessageData,
    ) -> Result<Option<Arc<AgentEvent>>> {
        replacement
            .validate()
            .map_err(|reason| AgentError::InvalidInput(reason.into()))?;
        if input_id.is_empty()
            || deletion_id.is_empty()
            || input_id == deletion_id
            || replacement.effective_mode() != InputMode::Queue
            || replacement.handover.is_some()
            || !replacement.blocks.is_empty()
            || replacement
                .submission_id
                .as_ref()
                .is_none_or(|id| id.is_empty())
            || !matches!(
                replacement.user.as_ref().map(|user| user.content.as_slice()),
                Some([ContentBlock::Text { text }]) if !text.trim().is_empty()
            )
        {
            return Err(AgentError::InvalidInput(
                "invalid held queue replacement".into(),
            ));
        }
        let first_sequence = expected_head
            .checked_add(1)
            .ok_or_else(|| AgentError::InvalidInput("invalid queue head".into()))?;
        // Do not wait on the dispatcher or publication while holding this lock.
        // A release can change state before its input/applied is written, so
        // only the queue's own held status can decide, not the event history.
        let state = self.state.lock().unwrap();
        if let Some(error) = self.dispatcher.failure() {
            return Err(error);
        }
        if self.lifecycle.is_cancelled() || self.branch_phase.phase() != BranchPhase::Active {
            return Err(AgentError::Closed("InputQueue".into()));
        }
        let held_tail = state.entries.iter().rev().find(|entry| {
            matches!(
                entry.kind,
                EntryKind::Input {
                    mode: InputMode::Queue,
                    released: false,
                }
            )
        });
        if self.dispatcher.sequence() != expected_head
            || self.timeline.committed() != expected_head
            // Never use an edit to start execution during a stop transition.
            || (state.turn.is_none() && !state.starting)
            || held_tail.is_none_or(|entry| entry.id != input_id)
        {
            return Ok(None);
        }
        let deletion = EventKind::InputDeleted(InputDeletedData {
            input_id: input_id.to_owned(),
        });
        let replacement = EventKind::InputMessage(replacement);
        let mut moved = false;
        let committed = self.timeline.append_batch_registered(
            vec![
                EventDraft::new(deletion.clone()).with_id(deletion_id),
                EventDraft::new(replacement.clone()),
            ],
            |events| {
                let [deleted, added] = events else {
                    return Err(AgentError::fault("InputQueue", "invalid queue edit batch"));
                };
                // Runs inside the timeline commit lock before allocating any
                // sequence or handing facts to storage. This covers release or
                // ingress outside the desktop lane, including pending writes.
                if deleted.sequence != first_sequence {
                    moved = true;
                    return Err(AgentError::InvalidInput("queue head changed".into()));
                }
                if let Some(error) = self.dispatcher.failure() {
                    return Err(error);
                }
                if self.lifecycle.is_cancelled() || self.branch_phase.phase() != BranchPhase::Active
                {
                    return Err(AgentError::Closed("InputQueue".into()));
                }
                if deleted.id != deletion_id
                    || deleted.parent_call_id.is_some()
                    || deleted.kind != deletion
                    || added.id == input_id
                    || added.id == deletion_id
                    || added.parent_call_id.is_some()
                    || added.kind != replacement
                {
                    return Err(AgentError::InvalidInput(
                        "queue edit changed before commit".into(),
                    ));
                }
                Ok(())
            },
        );
        if moved {
            return Ok(None);
        }
        Ok(Some(
            committed?.pop().expect("queue replacement ends the batch"),
        ))
    }
${replaceHeldTailBefore}`
  ]
]) {
  if (inputQueueExpected.split(before).length !== 2)
    throw new Error('Native held tail replacement seam changed')
  inputQueueExpected = inputQueueExpected.replace(before, after)
}
const inputQueueWithEdit = inputQueueExpected
for (const [before, after] of [
  [
    '    turn: Option<String>,',
    '    turn: Option<String>,\n    /// A stop has been dispatched for the open turn.\n    turn_stopping: bool,'
  ],
  [
    '                self.turn = Some(data.turn_id.clone());',
    '                self.turn = Some(data.turn_id.clone());\n                self.turn_stopping = false;'
  ],
  [
    '            EventKind::StopInterrupt(_) => {\n                self.starting = false;',
    `            EventKind::StopInterrupt(_) => {
                self.turn_stopping = self.turn.is_some();
                self.starting = false;`
  ],
  [
    '        self.turn = None;',
    '        self.turn = None;\n        self.turn_stopping = false;'
  ],
  [
    replaceHeldTailBefore,
    (await readFile(path.join(root, 'resources/dim-sdk/held-queue-reorder.rs'), 'utf8')) +
      replaceHeldTailBefore
  ]
]) {
  if (inputQueueExpected.split(before).length !== 2)
    throw new Error('Native held queue reorder seam changed')
  inputQueueExpected = inputQueueExpected.replace(before, after)
}
const inputQueueWithReorder = inputQueueExpected
const heldQueueSteer = await readFile(
  path.join(root, 'resources/dim-sdk/held-queue-steer.rs'),
  'utf8'
)
inputQueueExpected = inputQueueExpected.replace(
  replaceHeldTailBefore,
  heldQueueSteer + replaceHeldTailBefore
)
const inputQueueCurrent = await readFile(path.join(directory, inputQueueFile), 'utf8')
if (
  inputQueueCurrent !== inputQueueOriginal &&
  inputQueueCurrent !== inputQueueWithDeletion &&
  inputQueueCurrent !== inputQueueWithEdit &&
  inputQueueCurrent !== inputQueueWithReorder &&
  inputQueueCurrent !== inputQueueExpected
)
  throw new Error('Pinned native input queue has unexpected changes')
if (inputQueueCurrent !== inputQueueExpected)
  await writeFile(path.join(directory, inputQueueFile), inputQueueExpected)

const inputQueueRecoveryOriginal = git(['show', `HEAD:${inputQueueRecoveryFile}`]) + '\n'
const inputQueueRecoveryBefore = '        if state.turn.is_none() && latest_driver > boundary {'
const inputQueueRecoveryAfter = '        if state.turn.is_some() || latest_driver > boundary {'
const startingBefore = '            state.starting = latest_driver > interrupted;'
const startingAfter = `            if state.turn.is_some() {
                state.turn_stopping = interrupted > boundary;
            } else {
                state.starting = latest_driver > interrupted;
            }`
if (
  inputQueueRecoveryOriginal.split(inputQueueRecoveryBefore).length !== 2 ||
  inputQueueRecoveryOriginal.split(startingBefore).length !== 2
)
  throw new Error('Native queue interruption recovery seam changed')
const inputQueueRecoveryExpected = inputQueueRecoveryOriginal
  .replace(inputQueueRecoveryBefore, inputQueueRecoveryAfter)
  .replace(startingBefore, startingAfter)
const inputQueueRecoveryCurrent = await readFile(path.join(directory, inputQueueRecoveryFile), 'utf8')
if (
  inputQueueRecoveryCurrent !== inputQueueRecoveryOriginal &&
  inputQueueRecoveryCurrent !== inputQueueRecoveryExpected
)
  throw new Error('Pinned native input queue recovery has unexpected changes')
if (inputQueueRecoveryCurrent !== inputQueueRecoveryExpected)
  await writeFile(path.join(directory, inputQueueRecoveryFile), inputQueueRecoveryExpected)

const inputFlowTestsOriginal = git(['show', `HEAD:${inputFlowTestsFile}`]) + '\n'
const inputFlowTestsExpected =
  inputFlowTestsOriginal +
  '\n' +
  (await readFile(path.join(root, 'resources/dim-sdk/held-queue-reorder-tests.rs'), 'utf8'))
const inputFlowTestsCurrent = await readFile(path.join(directory, inputFlowTestsFile), 'utf8')
if (
  inputFlowTestsCurrent !== inputFlowTestsOriginal &&
  inputFlowTestsCurrent !== inputFlowTestsExpected
)
  throw new Error('Pinned native input flow tests have unexpected changes')
if (inputFlowTestsCurrent !== inputFlowTestsExpected)
  await writeFile(path.join(directory, inputFlowTestsFile), inputFlowTestsExpected)

const codeModeOriginal = git(['show', `HEAD:${codeModeFile}`]) + '\n'
const codeModeBefore = `            let _program = self.runs.acquire_program(&cancel).await?;
            run_program(
                self.executor.clone(),
                self.config.clone(),
                outer_call_id,
                code,
                context,
                cancel,
            )
            .await`
if (codeModeOriginal.split(codeModeBefore).length !== 2)
  throw new Error('Native Code Mode runner seam changed')
const codeModeExpected = codeModeOriginal.replace(
  codeModeBefore,
  `            let permit = self.runs.acquire_program(&cancel).await?;
            let worker_cancel = cancel.child_token();
            let _cancel_on_drop = worker_cancel.clone().drop_guard();
            let program = run_program(
                self.executor.clone(),
                self.config.clone(),
                outer_call_id,
                code,
                context,
                worker_cancel,
            );
            // Synchronous QuickJS evaluation must leave the host free to deliver events and stop.
            let runtime = tokio::runtime::Handle::current();
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                runtime.block_on(program)
            })
            .await
            .map_err(|error| HostError::failed(format!("Code Mode worker failed: {error}")))?`
)
const codeModeCurrent = await readFile(path.join(directory, codeModeFile), 'utf8')
if (codeModeCurrent !== codeModeOriginal && codeModeCurrent !== codeModeExpected)
  throw new Error('Pinned native Code Mode runner has unexpected changes')
if (codeModeCurrent !== codeModeExpected)
  await writeFile(path.join(directory, codeModeFile), codeModeExpected)

export const nativeSource = {
  sourceRevision: lock.sourceCommit,
  storeFormat: Number(
    (
      await readFile(path.join(directory, 'crates/dim-app-server/src/storage/sqlite.rs'), 'utf8')
    ).match(/pub const FORMAT: u32 = (\d+);/)?.[1]
  ),
  assemblyPatch: { path: filename, sha256: createHash('sha256').update(expected).digest('hex') },
  extensionPatches: [
    { path: assemblyFile, sha256: createHash('sha256').update(assemblyExpected).digest('hex') },
    { path: secretsFile, sha256: createHash('sha256').update(secretsExpected).digest('hex') },
    { path: servicesFile, sha256: createHash('sha256').update(servicesExpected).digest('hex') },
    { path: recordsFile, sha256: createHash('sha256').update(recordsExpected).digest('hex') },
    ...filePatches,
    ...mcpPatches,
    { path: titleFile, sha256: createHash('sha256').update(titleExpected).digest('hex') },
    { path: decisionFile, sha256: digest(decisionExpected) },
    { path: commandFile, sha256: digest(commandExpected) },
    { path: historyFile, sha256: digest(historyExpected) },
    { path: googleOptionsFile, sha256: digest(googleOptionsExpected) },
    { path: usageFile, sha256: digest(usageExpected) },
    { path: cliFile, sha256: digest(cliExpected) },
    { path: executionDefaultsFile, sha256: digest(executionDefaultsExpected) },
    ...endpointPatches,
    { path: waitFile, sha256: digest(waitExpected) },
    { path: agentLoopFile, sha256: digest(agentLoopExpected) },
    { path: inputQueueFile, sha256: digest(inputQueueExpected) },
    { path: inputQueueRecoveryFile, sha256: digest(inputQueueRecoveryExpected) },
    { path: inputFlowTestsFile, sha256: digest(inputFlowTestsExpected) },
    { path: codeModeFile, sha256: digest(codeModeExpected) }
  ]
}

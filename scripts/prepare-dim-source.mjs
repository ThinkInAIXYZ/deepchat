import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const lock = JSON.parse(await readFile(path.join(root, 'resources/dim-runtime-lock.json'), 'utf8'))
const nativeLock = JSON.parse(
  await readFile(path.join(root, 'resources/dim-native-host-lock.json'), 'utf8')
)
const directory = path.join(root, 'native/dim-source')
const digest = (content) => createHash('sha256').update(content).digest('hex')
function git(args, cwd = directory, input) {
  const result = spawnSync('git', ['-C', cwd, ...args], {
    input,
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
const sourcePatches = nativeLock.sourcePatches ?? []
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
const sessionStoreFile = 'crates/dim-app-server/src/storage/timeline.rs'
const mcpFile = 'crates/dim-app-server/src/mcp.rs'
const temporaryMcpFile = 'crates/dim-app-server/src/mcp/temporary.rs'
const titleFile = 'crates/dim-session-title/src/lib.rs'
const decisionFile = 'vendor/aimux/aimux-providers/src/jev.rs'
const commandFile = 'crates/dim-agent-capabilities/src/host_platform.rs'
const executorFile = 'crates/dim-agent-capabilities/src/tool_executor.rs'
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
// Dim #3353 layers on the existing counter rebuild fix. Reconstruct it from
// pinned inputs, never from a developer's potentially edited working copy.
const usagePatch = 'resources/dim-sdk/context-usage.patch'
const usageFiles = ['crates/dim-agent-capabilities/src/context_usage.rs', usageFile]
// These three overflow outputs become inputs to the usage patch. The manifest
// records only their final hashes, once each.
const usageInputs = new Map([
  [
    'crates/dim-agent-capabilities/src/context_policy.rs',
    'afee751afb3f727eae23f6356a6f190b980ead91b158a002824090b8d0f23ea2'
  ],
  [
    'crates/dim-agent-capabilities/src/context_preparation.rs',
    'f8a9fa906844585d33133ea25e74bfabae0eb2865c7e7c97f6592e75eff0c6fc'
  ],
  [
    'crates/dim-agent-capabilities/src/host.rs',
    'c6950b4eccb8ecabb769d61a7b046b124b9f17f96c01b473e20da76cea856ec4'
  ]
])
const usageBytes = await readFile(path.join(root, usagePatch))
if (nativeLock.extensionPatches.find((entry) => entry.path === usagePatch)?.sha256 !== digest(usageBytes))
  throw new Error(`Native usage patch digest mismatch: ${usagePatch}`)
const usagePatches = [{ path: usagePatch, sha256: digest(usageBytes) }]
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
const commandPrevious = commandOriginal.replace(
  commandBefore,
  commandArguments + '        command\n            .current_dir(&spec.cwd)'
)
let commandExpected = commandPrevious
for (const [before, after] of [
  [
    '*key != "version" && *key != "executablePath"',
    '*key != "version" && *key != "executablePath" && *key != "gitBashExecutableOverride"'
  ],
  [
    '#[derive(Debug, Clone, Copy, PartialEq, Eq)]\npub enum ShellSource {',
    '#[derive(Debug, Clone, PartialEq, Eq)]\npub enum ShellSource {\n    Wsl(String),'
  ],
  ['    GitBash,\n    Pwsh,', '    GitBash,\n    Wsl,\n    Pwsh,'],
  ['Self::GitBash => "git-bash",', 'Self::GitBash => "git-bash",\n            Self::Wsl => "wsl",'],
  [
    '            if config != resolved.config',
    `            // The WSL default can change without an exec-shell.json edit.
            if config != resolved.config
                || matches!(&resolved.status, ShellStatus::Available(shell) if shell.edition == ShellEdition::Wsl)`
  ],
  [
    '        let shell = match self.exec_shell().await {',
    '        let shell = match self.process_shell().await {'
  ],
  [
    '        let mut env = build_env(self);',
    `        let mut env = build_env(self);
        if self.os == Os::Windows && shell.edition == ShellEdition::Wsl {
            return Ok((wsl_process_spec(&shell, cwd, command, env)?, shell));
        }`
  ],
  [
    '    #[cfg(windows)]\n    let detected = native::detect(env).await;',
    `    #[cfg(windows)]
    if let Some(status) = resolve_wsl(explicit.as_deref(), env).await {
        return status;
    }
    #[cfg(windows)]
    let detected = native::detect_with_preference(env, explicit.as_deref()).await;`
  ],
  [
    String.raw`                "printf 'DIMCODE_GIT_BASH:%s' \"$MSYSTEM\"",`,
    `                // usr/bin/bash.exe can run without MSYSTEM. Check the runtime itself.
                r#"[[ -n $BASH_VERSION ]] || exit 1
case "$OSTYPE" in
  msys|msys2) ;;
  cygwin) [[ $(/usr/bin/uname.exe -o) == Msys ]] || exit 1 ;;
  *) exit 1 ;;
esac
printf 'DIMCODE_GIT_BASH:MSYS'"#,`
  ],
  [
    '        let collected = collect(env);',
    `        detect_with_preference(env, None).await
    }

    pub(super) async fn detect_with_preference(
        env: &[(OsString, OsString)],
        explicit: Option<&str>,
    ) -> Detection {
        let mut collected = collect(env);
        // An explicitly selected portable Git need not be on PATH. Apply the
        // same Git installation checks and bounded probe as for discovered paths.
        if let Some(path) = explicit.map(Path::new)
            && path.file_name().is_some_and(|name| name.eq_ignore_ascii_case("bash.exe"))
            && executable(path)
            && !collected.iter().any(|(found, _)| paths_equal(found, path))
        {
            collected.push((path.to_owned(), Edition::GitBash));
        }
        // A bash.exe on PATH can itself be a WSL launcher. Verify Git Bash
        // before probing it, so discovery never starts a distribution.
        collected.retain(|(path, edition)| {
            // ComSpec can also point at wsl.exe instead of cmd.exe.
            if path.file_name().is_some_and(|name| name.eq_ignore_ascii_case("wsl.exe")) {
                return false;
            }
            *edition != Edition::GitBash
                || git_root(path).is_some_and(|root| !bundled_git_root(&root, env))
        });`
  ],
  [
    `                let accepted = passed
                    && (*edition != Edition::GitBash
                        || git_root(path).is_some_and(|root| !bundled_git_root(&root, env)));
                if accepted {`,
    '                if passed {'
  ],
  [
    '        let auto = [Edition::Pwsh, Edition::WindowsPowershell, Edition::Cmd]',
    `        if let Some(path) = wsl_executable(env).filter(|path| executable(path)) {
            shells.push(Candidate { path, edition: Edition::Wsl });
        }
        let auto = [Edition::Pwsh, Edition::WindowsPowershell, Edition::Cmd]`
  ]
]) {
  if (commandExpected.split(before).length !== 2) throw new Error('Native WSL shell seam changed')
  commandExpected = commandExpected.replace(before, after)
}
commandExpected +=
  '\n' + (await readFile(path.join(root, 'resources/dim-sdk/windows-wsl.rs'), 'utf8'))
commandExpected +=
  '\n' + (await readFile(path.join(root, 'resources/dim-sdk/exec-shell-approval.rs'), 'utf8'))
const commandCurrent = await readFile(path.join(directory, commandFile), 'utf8')
if (![commandOriginal, commandPrevious, commandExpected].includes(commandCurrent))
  throw new Error('Pinned native command argument handling has unexpected changes')
if (commandCurrent !== commandExpected)
  await writeFile(path.join(directory, commandFile), commandExpected)
const executorOriginal = git(['show', `HEAD:${executorFile}`]) + '\n'
const admit = '    approval\n        .admit('
const execute = '    tool.handler.execute(call, context, cancel).await'
if (
  executorOriginal.split(admit).length !== 2 ||
  executorOriginal.split(execute).length !== 2 ||
  executorOriginal.indexOf(admit) >= executorOriginal.indexOf(execute)
)
  throw new Error('Native tool admission seam changed')
const invocation = executorOriginal.slice(
  executorOriginal.indexOf(admit),
  executorOriginal.indexOf(execute) + execute.length
)
const executorExpected = executorOriginal.replace(
  invocation,
  `    let is_exec = call.name == "exec";
    let run = async {
${invocation.replace(/^/gm, '    ')}
    };
    if is_exec {
        crate::host_platform::EXEC_CALL_SHELL
            .scope(Default::default(), run)
            .await
    } else {
        run.await
    }`
)
const executorCurrent = await readFile(path.join(directory, executorFile), 'utf8')
if (executorCurrent !== executorOriginal && executorCurrent !== executorExpected)
  throw new Error('Pinned native tool admission has unexpected changes')
if (executorCurrent !== executorExpected)
  await writeFile(path.join(directory, executorFile), executorExpected)
const promptFile = 'crates/dim-agent-capabilities/src/prompt_sources.rs'
const promptOriginal = git(['show', `HEAD:${promptFile}`]) + '\n'
const guidance = 'fn shell_guidance(edition: ShellEdition)'
const bash = '        ShellEdition::Bash => ("bash", POSIX_GUIDANCE),'
if (promptOriginal.split(guidance).length !== 2 || promptOriginal.split(bash).length !== 2)
  throw new Error('Native shell guidance seam changed')
const promptExpected = promptOriginal.replace(guidance, `pub ${guidance}`).replace(
  bash,
  `        ShellEdition::Wsl => (
            "wsl",
            "Commands run in bash in the default WSL distribution, starting in the translated workspace directory. Use Linux paths such as /mnt/c/... in shell commands. Use Windows paths for read, write, and edit. Include .exe when invoking Windows programs.",
        ),
${bash}`
)
const promptCurrent = await readFile(path.join(directory, promptFile), 'utf8')
if (promptCurrent !== promptOriginal && promptCurrent !== promptExpected)
  throw new Error('Pinned native shell guidance has unexpected changes')
if (promptCurrent !== promptExpected)
  await writeFile(path.join(directory, promptFile), promptExpected)
const cliFile = 'crates/dim-app-server/src/cli.rs'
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
const overflowFiles = [
  'crates/dim-agent-aimux/src/stream.rs',
  agentLoopFile,
  'crates/dim-agent-capabilities/src/context_policy.rs',
  'crates/dim-agent-capabilities/src/context_preparation.rs',
  'crates/dim-agent-capabilities/src/host.rs',
  'crates/dim-agent-capabilities/src/model_provider.rs',
  'crates/dim-agent-capabilities/src/model_provider/recovery.rs',
  'crates/dim-agent-capabilities/src/output.rs',
  'crates/dim-agent-capabilities/src/summary_strategy.rs',
  'crates/dim-agent-capabilities/tests/context_flow.rs',
  'crates/dim-agent-capabilities/tests/context_flow/product_summary.rs',
  'crates/dim-agent-capabilities/tests/host_flows.rs',
  'xtask/src/summary_eval.rs'
]
const inputQueueFile = 'crates/dim-agent-capabilities/src/input_queue.rs'
const codeModeFile = 'crates/dim-codemode/src/branch.rs'
// Keep the inactive Git Bash override in the same revision-checked write as
// the selected executable. Only executablePath selects the execution shell.
const shellSettingsPatches = []
for (const [file, replacements] of [
  [
    'crates/dim-app-server/src/exec_shell_settings.rs',
    [
      [
        '    executable_path: Option<String>,',
        '    executable_path: Option<String>,\n    git_bash_executable_override: Option<String>,'
      ],
      [
        '                                            p.executable_path,',
        '                                            p.executable_path,\n                                            p.git_bash_executable_override,'
      ]
    ]
  ],
  [
    'crates/dim-agent-capabilities/src/host_platform/exec_shell_settings.rs',
    [
      [
        '        executable_path: Option<String>,',
        '        executable_path: Option<String>,\n        git_bash_executable_override: Option<String>,'
      ],
      ['let document = match executable_path', 'let mut document = match executable_path'],
      [
        '        let bytes = serde_json::to_vec_pretty(&document)',
        `        if let Some(path) = git_bash_executable_override {
            document["gitBashExecutableOverride"] = path.into();
        }
        let bytes = serde_json::to_vec_pretty(&document)`
      ]
    ]
  ]
]) {
  const original = git(['show', `HEAD:${file}`]) + '\n'
  let expected = original
  for (const [before, after] of replacements) {
    if (expected.split(before).length !== 2) throw new Error('Native shell settings seam changed')
    expected = expected.replace(before, after)
  }
  const current = await readFile(path.join(directory, file), 'utf8')
  if (current !== original && current !== expected)
    throw new Error('Pinned native shell settings have unexpected changes')
  if (current !== expected) await writeFile(path.join(directory, file), expected)
  shellSettingsPatches.push({ path: file, sha256: digest(expected) })
}
git([
  'diff',
  '--exit-code',
  '--',
  '.',
  `:!${filename}`,
  `:!${cliFile}`,
  `:!${azureDriversFile}`,
  `:!${aimuxDriverFile}`,
  `:!${assemblyFile}`,
  `:!${secretsFile}`,
  `:!${servicesFile}`,
  `:!${recordsFile}`,
  `:!${ownedFilesFile}`,
  `:!${sessionStoreFile}`,
  `:!${mcpFile}`,
  `:!${temporaryMcpFile}`,
  `:!${titleFile}`,
  `:!${decisionFile}`,
  `:!${commandFile}`,
  ...shellSettingsPatches.map((patch) => `:!${patch.path}`),
  `:!${executorFile}`,
  `:!${promptFile}`,
  `:!${historyFile}`,
  `:!${googleOptionsFile}`,
  ...usageFiles.map((file) => `:!${file}`),
  `:!${waitFile}`,
  ...overflowFiles.map((file) => `:!${file}`),
  `:!${inputQueueFile}`,
  `:!${codeModeFile}`,
  ...sourcePatches.flatMap((patch) => patch.files.map((file) => `:!${file.path}`))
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
const servicesExpected = servicesPrevious.replace(
  'pub use agents::{AgentIndex, SessionDeleted, SessionPermissions, SessionRef, SessionsError};',
  'pub use agent_records::{AgentRecord, AgentRecords, SessionOwner};\n' +
    'pub use agents::{AgentIndex, SessionDeleted, SessionPermissions, SessionRef, SessionsError};'
)
const servicesCurrent = await readFile(path.join(directory, servicesFile), 'utf8')
if (
  servicesCurrent !== servicesOriginal &&
  servicesCurrent !== servicesPrevious &&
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
  [sessionStoreFile, ['session-store-adopt.rs', 'session-store-relocate.rs']]
]) {
  const original = git(['show', `HEAD:${filename}`]) + '\n'
  let expected = original
  const accepted = [original]
  for (const extension of extensions) {
    expected += '\n' + (await readFile(path.join(root, 'resources/dim-sdk', extension), 'utf8'))
    accepted.push(expected)
  }
  const current = await readFile(path.join(directory, filename), 'utf8')
  if (!accepted.includes(current))
    throw new Error('Pinned native file owner has unexpected changes')
  if (current !== expected) await writeFile(path.join(directory, filename), expected)
  filePatches.push({ path: filename, sha256: createHash('sha256').update(expected).digest('hex') })
}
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
const cliCurrent = await readFile(path.join(directory, cliFile), 'utf8')
if (cliCurrent !== cliOriginal && cliCurrent !== cliExpected)
  throw new Error('Pinned native CLI has unexpected changes')
if (cliCurrent !== cliExpected) await writeFile(path.join(directory, cliFile), cliExpected)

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
// Accept exact overflow-only and usage-only outputs on upgrade. Never use
// working tree files as inputs to the patch chain.
const previousOutputs = [
  [
    'crates/dim-agent-aimux/src/stream.rs',
    '15e68936d8f0a518ec65150b8ebe1933dfbbb22550306ea2fc8bf3f3c1848b90'
  ],
  [
    'crates/dim-agent-aimux/src/stream.rs',
    'd7a4ad6446230ea589e26d43a66d99886472dbc4d4bab5ee698421228788db71'
  ],
  [
    'crates/dim-agent-capabilities/src/context_policy.rs',
    '2c425ae6db9d0ca91014e9f14d6089a212fcab4215dbbe5f7474c5ad711223b8'
  ],
  [
    'crates/dim-agent-capabilities/src/context_preparation.rs',
    '8fec29c044b6201973b9681fc6c86a312f037710e132b2ec04682534dddc8db4'
  ],
  [
    'crates/dim-agent-capabilities/src/host.rs',
    '0a922d81ec5229ea51d27ff93f82bed2a1424ef62523d1e5dc03e5001e07e971'
  ],
  [
    'crates/dim-agent-capabilities/src/model_provider.rs',
    '8f819646b97c18e92409b6acbb5478ad72a80bfa8be51f02ec75f85b622df86d'
  ],
  [
    'crates/dim-agent-capabilities/src/model_provider/recovery.rs',
    '29bb1378bc25d8f97570567aafbc0710ec0225c8109fa4ec8c75bc51555c7284'
  ],
  [
    'crates/dim-agent-capabilities/src/output.rs',
    'd65ea6571a2215d3c5b2d69608b20cf3fd83991731eeffc43f1ea12ce1b80d8f'
  ]
]
const overflowPatches = []
const stage = await mkdtemp(path.join(tmpdir(), 'deepchat-dim-patches-'))
try {
  const sources = new Map()
  const sourceFiles = new Map(
    sourcePatches.flatMap((patch) => patch.files.map((file) => [file.path, file.sha256]))
  )
  for (const file of new Set([...usageFiles, ...overflowFiles, ...sourceFiles.keys()])) {
    const original = git(['show', `HEAD:${file}`]) + '\n'
    const base = file === agentLoopFile ? agentLoopExpected : file === usageFile ? usageExpected : original
    await mkdir(path.dirname(path.join(stage, file)), { recursive: true })
    await writeFile(path.join(stage, file), base)
    sources.set(file, new Set([digest(original), digest(base)]))
  }
  for (const [file, sha256] of previousOutputs) sources.get(file).add(sha256)

  // Verify the stream retry layer before applying #3350 and #3363 over it.
  const apply = ['-c', 'core.autocrlf=false', 'apply', '--no-index']
  for (const patch of sourcePatches) {
    const patchText = await readFile(path.join(root, patch.path), 'utf8')
    if (digest(patchText) !== patch.sha256)
      throw new Error(`Native source patch digest mismatch: ${patch.path}`)
    git([...apply, '-'], stage, patchText)
    for (const file of patch.files) {
      if (digest(await readFile(path.join(stage, file.path))) !== file.sha256)
        throw new Error(`Native source patch content mismatch: ${file.path}`)
      sources.get(file.path).add(file.sha256)
    }
  }
  git([...apply, path.join(root, 'resources/dim-sdk/context-overflow.patch')], stage)
  for (const file of overflowFiles) {
    sources.get(file).add(digest(await readFile(path.join(stage, file))))
  }
  git([...apply, path.join(root, 'resources/dim-sdk/summary-overflow.patch')], stage)

  for (const [file, expected] of usageInputs) {
    if (digest(await readFile(path.join(stage, file))) !== expected)
      throw new Error(`Native usage patch input mismatch: ${file}`)
    sources.get(file).add(expected)
  }
  git([...apply, '-'], stage, usageBytes)

  const pending = []
  for (const [file, accepted] of sources) {
    const patched = await readFile(path.join(stage, file))
    const sha256 = digest(patched)
    if (usageFiles.includes(file)) {
      if (nativeLock.extensionPatches.find((entry) => entry.path === file)?.sha256 !== sha256)
        throw new Error(`Native usage patch digest mismatch: ${file}`)
      usagePatches.push({ path: file, sha256 })
    } else if (overflowFiles.includes(file)) {
      if (nativeLock.extensionPatches.find((entry) => entry.path === file)?.sha256 !== sha256)
        throw new Error(`Native overflow patch content mismatch: ${file}`)
      overflowPatches.push({ path: file, sha256 })
    } else if (sourceFiles.get(file) !== sha256) {
      throw new Error(`Native source patch content mismatch: ${file}`)
    }
    const target = path.join(directory, file)
    const current = digest(await readFile(target))
    if (current === sha256) continue
    if (!accepted.has(current)) throw new Error(`Pinned dim source has unexpected changes: ${file}`)
    pending.push({ target, patched })
  }
  for (const { target, patched } of pending) await writeFile(target, patched)
} finally {
  await rm(stage, { recursive: true, force: true })
}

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
const inputQueueCurrent = await readFile(path.join(directory, inputQueueFile), 'utf8')
if (inputQueueCurrent !== inputQueueOriginal && inputQueueCurrent !== inputQueueExpected)
  throw new Error('Pinned native input queue has unexpected changes')
if (inputQueueCurrent !== inputQueueExpected)
  await writeFile(path.join(directory, inputQueueFile), inputQueueExpected)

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
  sourcePatches,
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
    { path: executorFile, sha256: digest(executorExpected) },
    { path: promptFile, sha256: digest(promptExpected) },
    { path: historyFile, sha256: digest(historyExpected) },
    { path: googleOptionsFile, sha256: digest(googleOptionsExpected) },
    ...usagePatches,
    { path: cliFile, sha256: digest(cliExpected) },
    ...endpointPatches,
    { path: waitFile, sha256: digest(waitExpected) },
    ...overflowPatches,
    { path: inputQueueFile, sha256: digest(inputQueueExpected) },
    { path: codeModeFile, sha256: digest(codeModeExpected) },
    ...shellSettingsPatches
  ]
}

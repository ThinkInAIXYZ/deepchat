#!/usr/bin/env node

import { chmod, mkdir, readFile, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { build } from 'vite'

const scriptDirectory = path.dirname(fileURLToPath(import.meta.url))
export const repositoryRoot = path.resolve(scriptDirectory, '..')
export const cliOutputDirectory = path.join(repositoryRoot, 'out', 'cli')

export const POSIX_LAUNCHER = `#!/bin/sh
set -eu

script_path="$0"
while [ -L "$script_path" ]; do
  case "$script_path" in
    */*) link_dir=\${script_path%/*} ;;
    *) link_dir=. ;;
  esac
  link_target=$(/usr/bin/readlink "$script_path" 2>/dev/null || readlink "$script_path" 2>/dev/null || true)
  [ -n "$link_target" ] || break
  case "$link_target" in
    /*) script_path="$link_target" ;;
    *) script_path="$link_dir/$link_target" ;;
  esac
done

case "$script_path" in
  */*) script_dir=\${script_path%/*} ;;
  *) script_dir=. ;;
esac
script_dir=$(CDPATH= cd -P -- "$script_dir" && pwd)
cli_module="$script_dir/deepchat.mjs"
node_bin=""

for candidate in \\
  "$script_dir/../runtime/node/bin/node" \\
  "$script_dir/../../runtime/node/bin/node"
do
  if [ -f "$candidate" ] && [ -x "$candidate" ]; then
    node_bin="$candidate"
    break
  fi
done

if [ -z "$node_bin" ] && command -v node >/dev/null 2>&1; then
  candidate=$(command -v node)
  if [ -f "$candidate" ] && [ -x "$candidate" ]; then
    node_bin="$candidate"
  fi
fi

find_toolchain_node() {
  tc_dir="$1"
  [ -d "$tc_dir" ] || return 0
  found=""
  for candidate in "$tc_dir"/*/bin/node "$tc_dir"/*/node; do
    if [ -f "$candidate" ] && [ -x "$candidate" ]; then
      found="$candidate"
    fi
  done
  if [ -n "$found" ]; then
    node_bin="$found"
    return 0
  fi
  for candidate in "$tc_dir/bin/node" "$tc_dir/node"; do
    if [ -f "$candidate" ] && [ -x "$candidate" ]; then
      node_bin="$candidate"
      return 0
    fi
  done
}

if [ -z "$node_bin" ] && [ -n "\${DEEPCHAT_USER_DATA_DIR:-}" ]; then
  find_toolchain_node "$DEEPCHAT_USER_DATA_DIR/toolchains/node"
fi

if [ -z "$node_bin" ] && [ -n "\${HOME:-}" ]; then
  find_toolchain_node "$HOME/Library/Application Support/DeepChat/toolchains/node"
  if [ -z "$node_bin" ] && [ -n "\${XDG_CONFIG_HOME:-}" ]; then
    find_toolchain_node "$XDG_CONFIG_HOME/DeepChat/toolchains/node"
  fi
  if [ -z "$node_bin" ]; then
    find_toolchain_node "$HOME/.config/DeepChat/toolchains/node"
  fi
  if [ -z "$node_bin" ]; then
    find_toolchain_node "$HOME/.deepchat/toolchains/node"
  fi
fi

if [ -z "$node_bin" ]; then
  for candidate in \\
    /opt/homebrew/bin/node \\
    /usr/local/bin/node \\
    /usr/local/opt/node/bin/node \\
    /opt/local/bin/node
  do
    if [ -f "$candidate" ] && [ -x "$candidate" ]; then
      node_bin="$candidate"
      break
    fi
  done
fi

if [ -z "$node_bin" ] && [ -n "\${HOME:-}" ]; then
  for candidate in \\
    "$HOME/.volta/bin/node" \\
    "$HOME/.fnm/current/bin/node" \\
    "$HOME/.local/share/mise/shims/node" \\
    "$HOME/.asdf/shims/node" \\
    "$HOME/.nvm/current/bin/node" \\
    "$HOME/.local/bin/node"
  do
    if [ -f "$candidate" ] && [ -x "$candidate" ]; then
      node_bin="$candidate"
      break
    fi
  done
  if [ -z "$node_bin" ] && [ -d "$HOME/.nvm/versions/node" ]; then
    found=""
    for candidate in "$HOME/.nvm/versions/node"/*/bin/node; do
      if [ -f "$candidate" ] && [ -x "$candidate" ]; then
        found="$candidate"
      fi
    done
    if [ -n "$found" ]; then
      node_bin="$found"
    fi
  fi
fi

if [ ! -f "$cli_module" ]; then
  printf '%s\\n' "DeepChat CLI bundle is missing: $cli_module" >&2
  exit 127
fi

if [ -n "$node_bin" ]; then
  exec "$node_bin" "$cli_module" "$@"
fi

printf '%s\\n' \\
  'DeepChat CLI requires Node.js >=20 (not bundled with the native desktop app by default).' \\
  'Checked:' \\
  '  - Bundled runtime (../runtime/node/bin/node)' \\
  '  - PATH and common install locations (/opt/homebrew/bin/node, /usr/local/bin/node, nvm/volta/fnm/mise/asdf)' \\
  '  - DeepChat managed Node toolchain (Settings -> Toolchains -> Node.js)' \\
  'Install Node.js >=20 (https://nodejs.org) or install the Node.js toolchain in DeepChat Settings, then retry.' >&2
exit 127
`

export const WINDOWS_LAUNCHER = `@echo off\r
setlocal\r
set "cli_module=%~dp0deepchat.mjs"\r
set "node_bin=%~dp0..\\runtime\\node\\node.exe"\r
if not exist "%node_bin%" set "node_bin=%~dp0..\\..\\runtime\\node\\node.exe"\r
if exist "%node_bin%" goto run_cli\r
set "node_bin="\r
for /f "delims=" %%i in ('where node 2^>nul') do (\r
  set "node_bin=%%i"\r
  goto run_cli\r
)\r
if defined DEEPCHAT_USER_DATA_DIR call :find_toolchain "%DEEPCHAT_USER_DATA_DIR%\\toolchains\\node"\r
if defined node_bin goto run_cli\r
if defined APPDATA call :find_toolchain "%APPDATA%\\DeepChat\\toolchains\\node"\r
if defined node_bin goto run_cli\r
if defined USERPROFILE call :find_toolchain "%USERPROFILE%\\.deepchat\\toolchains\\node"\r
if defined node_bin goto run_cli\r
if defined ProgramFiles if exist "%ProgramFiles%\\nodejs\\node.exe" set "node_bin=%ProgramFiles%\\nodejs\\node.exe"\r
if not defined node_bin if defined ProgramFiles(x86) if exist "%ProgramFiles(x86)%\\nodejs\\node.exe" set "node_bin=%ProgramFiles(x86)%\\nodejs\\node.exe"\r
if not defined node_bin if defined LOCALAPPDATA if exist "%LOCALAPPDATA%\\Programs\\nodejs\\node.exe" set "node_bin=%LOCALAPPDATA%\\Programs\\nodejs\\node.exe"\r
if not defined node_bin if defined USERPROFILE if exist "%USERPROFILE%\\.volta\\bin\\node.exe" set "node_bin=%USERPROFILE%\\.volta\\bin\\node.exe"\r
if defined node_bin goto run_cli\r
goto missing_runtime\r
:find_toolchain\r
set "tc_dir=%~1"\r
if not exist "%tc_dir%" goto :eof\r
for /d %%d in ("%tc_dir%\\*") do (\r
  if exist "%%~fd\\node.exe" set "node_bin=%%~fd\\node.exe"\r
  if exist "%%~fd\\bin\\node.exe" set "node_bin=%%~fd\\bin\\node.exe"\r
)\r
if defined node_bin goto :eof\r
if exist "%tc_dir%\\node.exe" set "node_bin=%tc_dir%\\node.exe"\r
if not defined node_bin if exist "%tc_dir%\\bin\\node.exe" set "node_bin=%tc_dir%\\bin\\node.exe"\r
goto :eof\r
:run_cli\r
if not exist "%cli_module%" (\r
  echo DeepChat CLI bundle is missing: %cli_module% 1>&2\r
  exit /b 127\r
)\r
"%node_bin%" "%cli_module%" %*\r
exit /b %errorlevel%\r
:missing_runtime\r
echo DeepChat CLI requires Node.js ^>=20 (not bundled with the native desktop app by default). 1>&2\r
echo Install Node.js ^>=20 (https://nodejs.org) or install the Node.js toolchain in DeepChat Settings -^> Toolchains -^> Node.js, then retry. 1>&2\r
exit /b 127\r
`

export async function buildCli(options = {}) {
  const packageJson = JSON.parse(
    await readFile(path.join(repositoryRoot, 'package.json'), 'utf8')
  )
  const outDir = options.outDir ? path.resolve(options.outDir) : cliOutputDirectory

  await build({
    configFile: false,
    root: repositoryRoot,
    publicDir: false,
    resolve: {
      alias: {
        '@shared': path.join(repositoryRoot, 'src', 'shared')
      }
    },
    define: {
      __DEEPCHAT_CLI_VERSION__: JSON.stringify(packageJson.version)
    },
    build: {
      target: 'node24',
      outDir,
      emptyOutDir: true,
      copyPublicDir: false,
      minify: 'esbuild',
      lib: {
        entry: path.join(repositoryRoot, 'src', 'cli', 'index.ts'),
        formats: ['es']
      },
      rollupOptions: {
        external: [/^node:/],
        output: {
          format: 'es',
          entryFileNames: 'deepchat.mjs',
          inlineDynamicImports: true,
          banner: '#!/usr/bin/env node'
        }
      }
    },
    logLevel: options.logLevel ?? 'info'
  })

  await mkdir(outDir, { recursive: true })
  await writeFile(path.join(outDir, 'deepchat'), POSIX_LAUNCHER, { mode: 0o755 })
  await chmod(path.join(outDir, 'deepchat'), 0o755)
  await writeFile(path.join(outDir, 'deepchat.cmd'), WINDOWS_LAUNCHER, 'utf8')
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  buildCli().catch((error) => {
    console.error(error instanceof Error ? error.message : error)
    process.exitCode = 1
  })
}

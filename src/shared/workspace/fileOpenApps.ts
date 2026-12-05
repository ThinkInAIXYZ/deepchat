export type WorkspaceFileOpenAppKind = 'editor' | 'terminal'

export type WorkspaceFileOpenAppPlatform = 'darwin' | 'win32' | 'linux'

export type WorkspaceFileOpenAppDetect =
  | { type: 'macBundleId'; bundleIds: string[] }
  | { type: 'winExecutable'; exeNames: string[] }
  | { type: 'linuxApp'; binary?: string; desktopIds?: string[] }

export type WorkspaceFileOpenAppLaunch =
  | { type: 'macOpenA' }
  | { type: 'exec'; args?: string[] }
  | { type: 'desktopEntry' }

export type WorkspaceFileOpenAppDefinition = {
  id: string
  name: string
  kind: WorkspaceFileOpenAppKind
  detect: Partial<Record<WorkspaceFileOpenAppPlatform, WorkspaceFileOpenAppDetect>>
  launch: Partial<Record<WorkspaceFileOpenAppPlatform, WorkspaceFileOpenAppLaunch>>
}

export function buildLaunchArgs(args: readonly string[] | undefined, targetPath: string): string[] {
  if (!args?.length) {
    return [targetPath]
  }

  return args.some((arg) => arg.includes('{path}'))
    ? args.map((arg) => arg.replace('{path}', targetPath))
    : [...args, targetPath]
}

function editor(
  id: string,
  name: string,
  targets: { bundleIds?: string[]; exeNames?: string[]; binary?: string; desktopIds?: string[] }
): WorkspaceFileOpenAppDefinition {
  const detect: WorkspaceFileOpenAppDefinition['detect'] = {}
  const launch: WorkspaceFileOpenAppDefinition['launch'] = {}

  if (targets.bundleIds) {
    detect.darwin = { type: 'macBundleId', bundleIds: targets.bundleIds }
    launch.darwin = { type: 'macOpenA' }
  }
  if (targets.exeNames) {
    detect.win32 = { type: 'winExecutable', exeNames: targets.exeNames }
    launch.win32 = { type: 'exec' }
  }
  if (targets.binary || targets.desktopIds) {
    detect.linux = { type: 'linuxApp', binary: targets.binary, desktopIds: targets.desktopIds }
    launch.linux = { type: 'exec' }
  }

  return { id, name, kind: 'editor', detect, launch }
}

export const WORKSPACE_FILE_OPEN_APPS: readonly WorkspaceFileOpenAppDefinition[] = [
  editor('vscode', 'VS Code', {
    bundleIds: ['com.microsoft.VSCode'],
    exeNames: ['Code.exe'],
    binary: 'code',
    desktopIds: ['code.desktop', 'visual-studio-code.desktop', 'com.visualstudio.code.desktop']
  }),
  editor('vscode-insiders', 'VS Code Insiders', {
    bundleIds: ['com.microsoft.VSCodeInsiders'],
    exeNames: ['Code - Insiders.exe'],
    binary: 'code-insiders',
    desktopIds: ['code-insiders.desktop']
  }),
  editor('vscodium', 'VSCodium', {
    bundleIds: ['com.vscodium', 'com.visualstudio.code.oss'],
    exeNames: ['VSCodium.exe'],
    binary: 'codium',
    desktopIds: ['codium.desktop', 'vscodium.desktop', 'com.vscodium.codium.desktop']
  }),
  editor('cursor', 'Cursor', {
    bundleIds: ['com.todesktop.230313mzl4w4u92'],
    exeNames: ['Cursor.exe'],
    binary: 'cursor',
    desktopIds: ['cursor.desktop']
  }),
  editor('windsurf', 'Windsurf', {
    bundleIds: ['com.exafunction.windsurf'],
    exeNames: ['Windsurf.exe'],
    binary: 'windsurf',
    desktopIds: ['windsurf.desktop']
  }),
  editor('zed', 'Zed', {
    bundleIds: ['dev.zed.Zed'],
    binary: 'zed',
    desktopIds: ['dev.zed.Zed.desktop', 'zed.desktop']
  }),
  editor('sublime-text', 'Sublime Text', {
    bundleIds: ['com.sublimetext.4', 'com.sublimetext.3'],
    exeNames: ['sublime_text.exe'],
    binary: 'subl',
    desktopIds: ['sublime_text.desktop', 'com.sublimetext.three.desktop']
  }),
  editor('intellij', 'IntelliJ IDEA', {
    bundleIds: ['com.jetbrains.intellij', 'com.jetbrains.intellij.ce'],
    exeNames: ['idea64.exe'],
    binary: 'idea',
    desktopIds: [
      'intellij-idea-ultimate.desktop',
      'intellij-idea-community.desktop',
      'jetbrains-idea.desktop',
      'jetbrains-idea-ce.desktop',
      'com.jetbrains.IntelliJ-IDEA-Ultimate.desktop',
      'com.jetbrains.IntelliJ-IDEA-Community.desktop'
    ]
  }),
  editor('goland', 'GoLand', {
    bundleIds: ['com.jetbrains.goland'],
    exeNames: ['goland64.exe'],
    binary: 'goland',
    desktopIds: ['goland.desktop', 'jetbrains-goland.desktop', 'com.jetbrains.GoLand.desktop']
  }),
  editor('webstorm', 'WebStorm', {
    bundleIds: ['com.jetbrains.WebStorm'],
    exeNames: ['webstorm64.exe'],
    binary: 'webstorm',
    desktopIds: ['webstorm.desktop', 'jetbrains-webstorm.desktop', 'com.jetbrains.WebStorm.desktop']
  }),
  editor('pycharm', 'PyCharm', {
    bundleIds: ['com.jetbrains.pycharm', 'com.jetbrains.pycharm.ce'],
    exeNames: ['pycharm64.exe'],
    binary: 'pycharm',
    desktopIds: [
      'pycharm-professional.desktop',
      'pycharm-community.desktop',
      'jetbrains-pycharm.desktop',
      'jetbrains-pycharm-ce.desktop',
      'com.jetbrains.PyCharm-Professional.desktop',
      'com.jetbrains.PyCharm-Community.desktop'
    ]
  }),
  editor('rustrover', 'RustRover', {
    bundleIds: ['com.jetbrains.rustrover'],
    exeNames: ['rustrover64.exe'],
    binary: 'rustrover',
    desktopIds: [
      'rustrover.desktop',
      'jetbrains-rustrover.desktop',
      'com.jetbrains.RustRover.desktop'
    ]
  }),
  editor('clion', 'CLion', {
    bundleIds: ['com.jetbrains.CLion'],
    exeNames: ['clion64.exe'],
    binary: 'clion',
    desktopIds: ['clion.desktop', 'jetbrains-clion.desktop', 'com.jetbrains.CLion.desktop']
  }),
  editor('rider', 'Rider', {
    bundleIds: ['com.jetbrains.rider'],
    exeNames: ['rider64.exe'],
    binary: 'rider',
    desktopIds: ['rider.desktop', 'jetbrains-rider.desktop', 'com.jetbrains.Rider.desktop']
  }),
  editor('phpstorm', 'PhpStorm', {
    bundleIds: ['com.jetbrains.PhpStorm'],
    exeNames: ['phpstorm64.exe'],
    binary: 'phpstorm',
    desktopIds: ['phpstorm.desktop', 'jetbrains-phpstorm.desktop', 'com.jetbrains.PhpStorm.desktop']
  }),
  editor('rubymine', 'RubyMine', {
    bundleIds: ['com.jetbrains.rubymine'],
    exeNames: ['rubymine64.exe'],
    binary: 'rubymine',
    desktopIds: ['rubymine.desktop', 'jetbrains-rubymine.desktop', 'com.jetbrains.RubyMine.desktop']
  }),
  editor('fleet', 'Fleet', {
    bundleIds: ['com.jetbrains.fleet'],
    exeNames: ['Fleet.exe'],
    desktopIds: ['fleet.desktop', 'jetbrains-fleet.desktop']
  }),
  editor('android-studio', 'Android Studio', {
    bundleIds: ['com.google.android.studio'],
    exeNames: ['studio64.exe'],
    binary: 'studio',
    desktopIds: ['android-studio.desktop', 'com.google.AndroidStudio.desktop']
  }),
  editor('neovim', 'Neovim', {
    bundleIds: ['io.neovim.neovide', 'com.neovim.neovim'],
    binary: 'neovide',
    desktopIds: ['neovide.desktop', 'nvim.desktop', 'io.neovim.nvim.desktop']
  }),
  editor('emacs', 'Emacs', {
    bundleIds: ['org.gnu.Emacs'],
    exeNames: ['runemacs.exe'],
    binary: 'emacs',
    desktopIds: ['emacs.desktop']
  }),
  editor('xcode', 'Xcode', { bundleIds: ['com.apple.dt.Xcode'] }),

  {
    id: 'apple-terminal',
    name: 'Terminal',
    kind: 'terminal',
    detect: { darwin: { type: 'macBundleId', bundleIds: ['com.apple.Terminal'] } },
    launch: { darwin: { type: 'macOpenA' } }
  },
  {
    id: 'iterm2',
    name: 'iTerm2',
    kind: 'terminal',
    detect: { darwin: { type: 'macBundleId', bundleIds: ['com.googlecode.iterm2'] } },
    launch: { darwin: { type: 'macOpenA' } }
  },
  {
    id: 'warp',
    name: 'Warp',
    kind: 'terminal',
    detect: { darwin: { type: 'macBundleId', bundleIds: ['dev.warp.Warp-Stable'] } },
    launch: { darwin: { type: 'macOpenA' } }
  },
  {
    id: 'ghostty',
    name: 'Ghostty',
    kind: 'terminal',
    detect: {
      darwin: { type: 'macBundleId', bundleIds: ['com.mitchellh.ghostty'] },
      linux: { type: 'linuxApp', binary: 'ghostty' }
    },
    launch: {
      darwin: { type: 'macOpenA' },
      linux: { type: 'exec', args: ['--working-directory={path}'] }
    }
  },
  {
    id: 'wezterm',
    name: 'WezTerm',
    kind: 'terminal',
    detect: {
      darwin: { type: 'macBundleId', bundleIds: ['com.github.wez.wezterm'] },
      win32: { type: 'winExecutable', exeNames: ['wezterm-gui.exe'] },
      linux: { type: 'linuxApp', binary: 'wezterm' }
    },
    launch: {
      darwin: { type: 'macOpenA' },
      win32: { type: 'exec', args: ['start', '--cwd'] },
      linux: { type: 'exec', args: ['start', '--cwd'] }
    }
  },
  {
    id: 'kitty',
    name: 'kitty',
    kind: 'terminal',
    detect: {
      darwin: { type: 'macBundleId', bundleIds: ['net.kovidgoyal.kitty'] },
      linux: { type: 'linuxApp', binary: 'kitty' }
    },
    launch: {
      darwin: { type: 'macOpenA' },
      linux: { type: 'exec', args: ['--directory'] }
    }
  },
  {
    id: 'alacritty',
    name: 'Alacritty',
    kind: 'terminal',
    detect: {
      darwin: { type: 'macBundleId', bundleIds: ['org.alacritty'] },
      win32: { type: 'winExecutable', exeNames: ['alacritty.exe'] },
      linux: { type: 'linuxApp', binary: 'alacritty' }
    },
    launch: {
      darwin: { type: 'macOpenA' },
      win32: { type: 'exec', args: ['--working-directory'] },
      linux: { type: 'exec', args: ['--working-directory'] }
    }
  },
  {
    id: 'hyper',
    name: 'Hyper',
    kind: 'terminal',
    detect: {
      darwin: { type: 'macBundleId', bundleIds: ['co.zeit.hyper'] },
      win32: { type: 'winExecutable', exeNames: ['Hyper.exe'] },
      linux: { type: 'linuxApp', binary: 'hyper' }
    },
    launch: {
      darwin: { type: 'macOpenA' },
      win32: { type: 'exec' },
      linux: { type: 'exec' }
    }
  },
  {
    id: 'windows-terminal',
    name: 'Windows Terminal',
    kind: 'terminal',
    detect: { win32: { type: 'winExecutable', exeNames: ['wt.exe'] } },
    launch: { win32: { type: 'exec', args: ['-d'] } }
  },
  {
    id: 'gnome-terminal',
    name: 'GNOME Terminal',
    kind: 'terminal',
    detect: { linux: { type: 'linuxApp', binary: 'gnome-terminal' } },
    launch: { linux: { type: 'exec', args: ['--working-directory'] } }
  },
  {
    id: 'konsole',
    name: 'Konsole',
    kind: 'terminal',
    detect: { linux: { type: 'linuxApp', binary: 'konsole' } },
    launch: { linux: { type: 'exec', args: ['--workdir'] } }
  }
]

export function toFileOpenAppPlatform(platform: NodeJS.Platform): WorkspaceFileOpenAppPlatform {
  if (platform === 'darwin' || platform === 'win32') {
    return platform
  }
  return 'linux'
}

export function appsForPlatform(
  platform: WorkspaceFileOpenAppPlatform
): WorkspaceFileOpenAppDefinition[] {
  return WORKSPACE_FILE_OPEN_APPS.filter(
    (definition) => definition.detect[platform] && definition.launch[platform]
  )
}

import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { LOCAL_CONTROL_AGENT_TOKEN_ENV } from '@shared/contracts/localControl'
import { AgentCliCommandAccess, resolveBundledCliDirectory } from '@/cli/agentCommandAccess'
import {
  AgentCliTokenAuthority,
  buildAgentCliProgrammaticInvocationHash,
  type ArmedAgentCliProgrammaticToken
} from '@/cli/agentTokenAuthority'
import { CommandPermissionService } from '@/tool/permission/commandPermissionService'
import {
  CMD_COMMAND_SHELL,
  POSIX_COMMAND_SHELL,
  WINDOWS_POWERSHELL_COMMAND_SHELL
} from '../../helpers/commandShell'

const temporaryDirectories: string[] = []

const createEnvironment = (
  access: AgentCliCommandAccess,
  conversationId: string,
  command: string
) => access.createEnvironment(conversationId, command, POSIX_COMMAND_SHELL)

async function createCliDirectory(platform: NodeJS.Platform = 'darwin') {
  const root = await mkdtemp(path.join(os.tmpdir(), 'deepchat-agent-cli-'))
  temporaryDirectories.push(root)
  const directory = path.join(root, 'out', 'cli')
  await mkdir(directory, { recursive: true })
  await writeFile(path.join(directory, platform === 'win32' ? 'deepchat.cmd' : 'deepchat'), '')
  return { root, directory }
}

afterEach(async () => {
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) => rm(directory, { recursive: true }))
  )
})

describe('AgentCliCommandAccess', () => {
  it('injects only an already armed exact-operation token without minting another grant', async () => {
    const { directory } = await createCliDirectory()
    const authority = new AgentCliTokenAuthority()
    const issue = vi.spyOn(authority, 'issue')
    const access = new AgentCliCommandAccess({
      tokenAuthority: authority,
      commandPermission: new CommandPermissionService(),
      resolveCliDirectory: () => directory
    })
    const params = { target: 'remote_search', arguments: {} }
    const stdin = JSON.stringify(params)
    const armed = {
      token: 'p'.repeat(43),
      conversationId: 'conversation-1',
      programmaticOperation: {
        command: { domain: 'tool', verb: 'call' },
        route: 'tool.call',
        canonicalInvocationHash: buildAgentCliProgrammaticInvocationHash({
          command: { domain: 'tool', verb: 'call' },
          route: 'tool.call',
          params
        }),
        operation: { sessionId: 'conversation-1' }
      }
    } as unknown as ArmedAgentCliProgrammaticToken

    expect(
      access.createProgrammaticEnvironment(
        armed,
        ' conversation-1 ',
        'deepchat tool call',
        stdin,
        POSIX_COMMAND_SHELL
      )
    ).toEqual({
      variables: { [LOCAL_CONTROL_AGENT_TOKEN_ENV]: armed.token },
      prependPath: [directory]
    })
    expect(issue).not.toHaveBeenCalled()
    expect(authority.snapshot()).toEqual({ tokens: 0, conversations: 0 })

    expect(() =>
      access.createProgrammaticEnvironment(
        armed,
        'conversation-2',
        'deepchat tool call',
        stdin,
        POSIX_COMMAND_SHELL
      )
    ).toThrow(/does not match its exact invocation/)
    expect(() =>
      access.createProgrammaticEnvironment(
        armed,
        'conversation-1',
        'deepchat tool call --target remote',
        stdin,
        POSIX_COMMAND_SHELL
      )
    ).toThrow(/does not match its exact invocation/)
    expect(() =>
      access.createProgrammaticEnvironment(
        armed,
        'conversation-1',
        'deepchat tool call',
        '{"target":"changed","arguments":{}}',
        POSIX_COMMAND_SHELL
      )
    ).toThrow(/does not match its exact invocation/)
  })

  it('fails closed when an armed Programmatic invocation has no bundled launcher', () => {
    const access = new AgentCliCommandAccess({
      tokenAuthority: new AgentCliTokenAuthority(),
      commandPermission: new CommandPermissionService(),
      resolveCliDirectory: () => null
    })
    const params = { steps: [{ target: 'remote_search', arguments: {} }] }
    const stdin = JSON.stringify(params)
    const armed = {
      token: 'p'.repeat(43),
      conversationId: 'conversation-1',
      programmaticOperation: {
        command: { domain: 'tool', verb: 'batch' },
        route: 'tool.batch',
        canonicalInvocationHash: buildAgentCliProgrammaticInvocationHash({
          command: { domain: 'tool', verb: 'batch' },
          route: 'tool.batch',
          params
        }),
        operation: { sessionId: 'conversation-1' }
      }
    } as unknown as ArmedAgentCliProgrammaticToken

    expect(() =>
      access.createProgrammaticEnvironment(
        armed,
        'conversation-1',
        'deepchat tool batch',
        stdin,
        POSIX_COMMAND_SHELL
      )
    ).toThrow(/Bundled DeepChat CLI is unavailable/)
  })

  it.each([POSIX_COMMAND_SHELL, WINDOWS_POWERSHELL_COMMAND_SHELL, CMD_COMMAND_SHELL])(
    'injects an exact multi-term discovery grant for the $dialect shell',
    async (commandShell) => {
      const { directory } = await createCliDirectory()
      const access = new AgentCliCommandAccess({
        tokenAuthority: new AgentCliTokenAuthority(),
        commandPermission: new CommandPermissionService(),
        resolveCliDirectory: () => directory
      })
      const command = 'deepchat tool search --query "calendar mail" --limit 4'
      const armed = {
        token: 'd'.repeat(43),
        conversationId: 'conversation-1',
        programmaticOperation: {
          command: { domain: 'tool', verb: 'search' },
          route: 'tool.search',
          canonicalInvocationHash: buildAgentCliProgrammaticInvocationHash({
            command: { domain: 'tool', verb: 'search' },
            route: 'tool.search',
            params: { query: 'calendar mail', limit: 4 }
          }),
          operation: { sessionId: 'conversation-1' }
        }
      } as unknown as ArmedAgentCliProgrammaticToken

      expect(
        access.createProgrammaticEnvironment(
          armed,
          'conversation-1',
          command,
          undefined,
          commandShell
        )
      ).toEqual({
        variables: { [LOCAL_CONTROL_AGENT_TOKEN_ENV]: armed.token },
        prependPath: [directory]
      })
    }
  )

  it.each([POSIX_COMMAND_SHELL, WINDOWS_POWERSHELL_COMMAND_SHELL, CMD_COMMAND_SHELL])(
    'normalizes an exact double-quoted describe target for the $dialect shell',
    async (commandShell) => {
      const { directory } = await createCliDirectory()
      const access = new AgentCliCommandAccess({
        tokenAuthority: new AgentCliTokenAuthority(),
        commandPermission: new CommandPermissionService(),
        resolveCliDirectory: () => directory
      })
      const command = 'deepchat tool describe --target "calendar_search"'
      const armed = {
        token: 'd'.repeat(43),
        conversationId: 'conversation-1',
        programmaticOperation: {
          command: { domain: 'tool', verb: 'describe' },
          route: 'tool.describe',
          canonicalInvocationHash: buildAgentCliProgrammaticInvocationHash({
            command: { domain: 'tool', verb: 'describe' },
            route: 'tool.describe',
            params: { target: 'calendar_search' }
          }),
          operation: { sessionId: 'conversation-1' }
        }
      } as unknown as ArmedAgentCliProgrammaticToken

      expect(
        access.createProgrammaticEnvironment(
          armed,
          'conversation-1',
          command,
          undefined,
          commandShell
        )
      ).toEqual({
        variables: { [LOCAL_CONTROL_AGENT_TOKEN_ENV]: armed.token },
        prependPath: [directory]
      })
    }
  )

  it.each([POSIX_COMMAND_SHELL, WINDOWS_POWERSHELL_COMMAND_SHELL, CMD_COMMAND_SHELL])(
    'rejects noncanonical multi-term discovery syntax for the $dialect shell',
    async (commandShell) => {
      const { directory } = await createCliDirectory()
      const access = new AgentCliCommandAccess({
        tokenAuthority: new AgentCliTokenAuthority(),
        commandPermission: new CommandPermissionService(),
        resolveCliDirectory: () => directory
      })
      const armed = {
        conversationId: 'conversation-1',
        programmaticOperation: { operation: { sessionId: 'conversation-1' } }
      } as unknown as ArmedAgentCliProgrammaticToken

      expect(() =>
        access.createProgrammaticEnvironment(
          armed,
          'conversation-1',
          'deepchat tool search --query "calendar $HOME"',
          undefined,
          commandShell
        )
      ).toThrow(/does not match its exact invocation/)
    }
  )

  it.each([
    'deepchat --json model invoke',
    'deepchat model',
    'deepchat run watch --run conversation-1',
    'deepchat provider remove --provider provider-1',
    'deepchat tool search --query calendar',
    'deepchat tool describe --target calendar_search',
    'deepchat tool call',
    'deepchat tool batch',
    'deepchat unknown command',
    'deepchat model invoke > output.txt',
    'deepchat model invoke | tee output.txt',
    'FOO=bar deepchat model invoke',
    `deepchat model invoke --prompt $${LOCAL_CONTROL_AGENT_TOKEN_ENV}`
  ])('blocks human-token fallback without issuing authority for %j', async (command) => {
    const { directory } = await createCliDirectory()
    const authority = new AgentCliTokenAuthority()
    const access = new AgentCliCommandAccess({
      tokenAuthority: authority,
      commandPermission: new CommandPermissionService(),
      resolveCliDirectory: () => directory
    })

    expect(createEnvironment(access, 'conversation-1', command)).toEqual({
      variables: { [LOCAL_CONTROL_AGENT_TOKEN_ENV]: '' },
      prependPath: []
    })
    expect(authority.snapshot()).toEqual({ tokens: 0, conversations: 0 })
  })

  it('blocks case-insensitive token references under Windows PowerShell', async () => {
    const { directory } = await createCliDirectory('win32')
    const authority = new AgentCliTokenAuthority()
    const access = new AgentCliCommandAccess({
      tokenAuthority: authority,
      commandPermission: new CommandPermissionService(),
      resolveCliDirectory: () => directory
    })

    expect(
      access.createEnvironment(
        'conversation-1',
        'deepchat model invoke --prompt $env:deepchat_cli_agent_token',
        WINDOWS_POWERSHELL_COMMAND_SHELL
      )
    ).toEqual({
      variables: { [LOCAL_CONTROL_AGENT_TOKEN_ENV]: '' },
      prependPath: []
    })
    expect(authority.snapshot()).toEqual({ tokens: 0, conversations: 0 })
  })

  it('blocks case-insensitive CMD token expansion without issuing authority', async () => {
    const { directory } = await createCliDirectory('win32')
    const authority = new AgentCliTokenAuthority()
    const access = new AgentCliCommandAccess({
      tokenAuthority: authority,
      commandPermission: new CommandPermissionService(),
      resolveCliDirectory: () => directory
    })

    expect(
      access.createEnvironment(
        'conversation-1',
        'deepchat model invoke --prompt %deepchat_cli_agent_token%',
        CMD_COMMAND_SHELL
      )
    ).toEqual({
      variables: { [LOCAL_CONTROL_AGENT_TOKEN_ENV]: '' },
      prependPath: []
    })
    expect(authority.snapshot()).toEqual({ tokens: 0, conversations: 0 })
  })

  it('fails closed without a built launcher', () => {
    const authority = new AgentCliTokenAuthority()
    const access = new AgentCliCommandAccess({
      tokenAuthority: authority,
      commandPermission: new CommandPermissionService(),
      resolveCliDirectory: () => null
    })

    expect(createEnvironment(access, 'conversation-1', 'deepchat system status')).toEqual({
      variables: { [LOCAL_CONTROL_AGENT_TOKEN_ENV]: '' },
      prependPath: []
    })
    expect(authority.snapshot()).toEqual({ tokens: 0, conversations: 0 })
  })
})

describe('resolveBundledCliDirectory', () => {
  it('finds development and packaged launchers without guessing a missing path', async () => {
    const development = await createCliDirectory()
    expect(
      resolveBundledCliDirectory({
        appPath: development.root,
        resourcesPath: '/unused',
        isPackaged: false,
        platform: 'darwin',
        isFile: (filePath) => filePath === path.join(development.directory, 'deepchat')
      })
    ).toBe(development.directory)

    const packagedRoot = await mkdtemp(path.join(os.tmpdir(), 'deepchat-packaged-cli-'))
    temporaryDirectories.push(packagedRoot)
    const packagedDirectory = path.join(packagedRoot, 'app.asar.unpacked', 'cli')
    await mkdir(packagedDirectory, { recursive: true })
    await writeFile(path.join(packagedDirectory, 'deepchat.cmd'), '')
    expect(
      resolveBundledCliDirectory({
        appPath: '/unused',
        resourcesPath: packagedRoot,
        isPackaged: true,
        platform: 'win32',
        isFile: (filePath) => filePath === path.join(packagedDirectory, 'deepchat.cmd')
      })
    ).toBe(packagedDirectory)
    expect(
      resolveBundledCliDirectory({
        appPath: '/missing',
        resourcesPath: '/missing',
        isPackaged: false,
        platform: 'linux',
        isFile: () => false
      })
    ).toBeNull()
  })
})

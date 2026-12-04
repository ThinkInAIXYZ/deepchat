import { expect, it, vi } from 'vitest'
import type { MCPServerConfig } from '@shared/types/mcp'
import { nativeMcpStdio } from '@/mcp/nativeStdio'

const server = (patch: Partial<MCPServerConfig> = {}): MCPServerConfig => ({
  command: 'node',
  args: ['server.mjs'],
  env: {},
  descriptions: '',
  icons: '',
  enabled: true,
  type: 'stdio',
  ...patch
})
const packaging = () => ({
  home: '/desktop-home',
  paths: ['/managed/bin'],
  expand: (value: string) => value.replace('~/', '/desktop-home/'),
  rewrite: vi.fn((_command: string, args: string[]) => ({ command: '/managed/node', args })),
  npmRegistry: 'https://npm.example',
  uvRegistry: 'https://uv.example'
})

it('selects the product compatibility bridge for explicit process isolation or CWD', () => {
  const options = packaging()
  expect(nativeMcpStdio(server({ cwd: '/workspace' }), options)).toBeNull()
  expect(nativeMcpStdio(server({ inheritEnv: 'minimal' }), options)).toBeNull()
  expect(options.rewrite).not.toHaveBeenCalled()
})

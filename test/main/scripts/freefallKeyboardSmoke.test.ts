import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { access, mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { createInterface } from 'node:readline'
import { Client } from '@modelcontextprotocol/client'
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio'
import { expect, it, vi } from 'vitest'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

// Build the verification bundle first. The helper needs its normal macOS input and capture grants.
it.runIf(process.platform === 'darwin' && process.env.DEEPCHAT_FREEFALL_GUI_SMOKE === '1')(
  'creates a document and writes text to its own AppKit window across a blinking caret',
  async () => {
    const helper = path.resolve(
      'build/managed-helpers/DeepChat Freefall.app/Contents/MacOS/deepchat-freefall'
    )
    await access(helper)
    const root = await mkdtemp(path.join(tmpdir(), 'freefall-keyboard-'))
    const executable = path.join(root, 'FreefallKeyboardWindow')
    try {
      execFileSync(
        'xcrun',
        [
          '--sdk',
          'macosx',
          'swiftc',
          '-parse-as-library',
          'test/main/scripts/fixtures/FreefallKeyboardWindow.swift',
          '-o',
          executable
        ],
        { timeout: 30000 }
      )
      const app = spawn(executable, [], { stdio: ['pipe', 'pipe', 'inherit'], timeout: 30000 })
      const closed = once(app, 'close')
      const output = createInterface({ input: app.stdout })[Symbol.asyncIterator]()
      const client = new Client({ name: 'deepchat-keyboard-smoke', version: '1' })
      try {
        const ready = /^window (\d+)$/.exec((await output.next()).value ?? '')
        if (!ready || !app.pid) throw new Error('The fixture did not publish its window')
        const target = { pid: app.pid, window_id: Number(ready[1]) }
        const scope = 'a'.repeat(64)
        const call = (name: string, args: Record<string, unknown>, turn = scope) =>
          client.callTool({
            name,
            arguments: { ...target, ...args },
            _meta: { 'deepchat.dev/scope': turn }
          })
        await client.connect(
          new StdioClientTransport({
            command: helper,
            args: ['mcp', '--embedded'],
            env: { DEEPCHAT_PLUGIN_ID: 'com.deepchat.plugins.freefall' }
          })
        )
        const observe = async (turn = scope) => {
          const observation = await call('get_window_state', { include_screenshot: true }, turn)
          const id = observation.structuredContent?.snapshot_id
          const image = observation.content.find((item) => item.type === 'image')
          if (typeof id !== 'string' || image?.type !== 'image')
            throw new Error('No fixture snapshot')
          return { id, pixels: image.data }
        }
        const shortcut = (id: string) => call('hotkey', { snapshot_id: id, keys: 'cmd+n' })
        // AppKit publishes its window number before ScreenCaptureKit can enumerate it.
        const first = await vi.waitFor(() => observe(), { timeout: 5000, interval: 100 })
        const created = await call('press_key', {
          snapshot_id: first.id,
          keys: 'cmd+n',
          include_screenshot: true
        })
        expect(created.isError).toBeFalsy()
        expect(created.structuredContent).toMatchObject({
          delivery: { delivered_count: 1 },
          screenshot: { status: 'failed', reason: expect.stringMatching(/^(changed|unavailable)$/) }
        })
        expect(created.structuredContent).not.toHaveProperty('snapshot_id')
        expect((await output.next()).value).toBe('new document')

        // The command opened a different window. Locate the editor without sending New again.
        const listed = await client.callTool({ name: 'list_windows', arguments: { pid: app.pid } })
        const windows = listed.structuredContent?.windows
        if (!Array.isArray(windows) || windows.length !== 1) throw new Error('Expected one editor')
        const [editor] = windows
        expect(editor).toMatchObject({
          pid: app.pid,
          window_id: expect.any(Number),
          title: expect.stringContaining('Freefall keyboard smoke editor')
        })
        expect(editor.window_id).not.toBe(target.window_id)
        target.window_id = editor.window_id
        // The first newline begins a 20-unit Unicode event in the old event encoder.
        const note = 'Freefall 测试标题 123456\n第二段 Mixed English and 中文\r\n结尾。'
        const text = await call('type_text', {
          snapshot_id: (await observe()).id,
          text: note,
          include_screenshot: true
        })
        expect(text.isError).toBeFalsy()
        app.stdin.write('read-text\n')
        const actual = Buffer.from((await output.next()).value ?? '', 'base64').toString('utf8')
        expect(actual).toBe(note.replace('\r\n', '\n'))

        for (const blink of [true, false]) {
          const original = await observe()
          app.stdin.write('show\n')
          expect((await output.next()).value).toBe('caret shown')
          // The other scope confirms the changed pixels without consuming the action snapshot.
          await vi.waitFor(
            async () => {
              expect((await observe('b'.repeat(64))).pixels !== original.pixels).toBe(true)
            },
            { timeout: 3000 }
          )
          if (blink) app.stdin.write('blink\n')
          const result = await shortcut(original.id)
          if (blink) {
            expect(result.isError).toBeFalsy()
            expect((await output.next()).value).toBe('caret hidden')
            expect((await output.next()).value).toBe('new document')
          } else {
            expect(result.isError).toBe(true)
            expect(result.content[0]).toMatchObject({
              type: 'text',
              text: expect.stringContaining('(appearanceChanged). No input was posted.')
            })
          }
        }
      } finally {
        app.kill()
        await Promise.all([client.close(), closed])
      }
    } finally {
      await rm(root, { recursive: true, force: true })
    }
  },
  65000
)

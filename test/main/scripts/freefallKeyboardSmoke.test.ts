import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { access, mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { createInterface } from 'node:readline'
import { Client } from '@modelcontextprotocol/client'
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio'
import sharp from 'sharp'
import { expect, it, vi } from 'vitest'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

// Build the verification bundle first. The helper needs its normal macOS input and capture grants.
it.runIf(process.platform === 'darwin' && process.env.DEEPCHAT_FREEFALL_GUI_SMOKE === '1')(
  'writes to a verified editor during other window activity and rejects a changed destination',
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
      const app = spawn(executable, [], { stdio: ['pipe', 'pipe', 'inherit'], timeout: 55000 })
      const closed = once(app, 'close')
      const output = createInterface({ input: app.stdout })[Symbol.asyncIterator]()
      const client = new Client({ name: 'deepchat-keyboard-smoke', version: '1' })
      const connect = async (client: Client) => {
        const transport = new StdioClientTransport({
          command: helper,
          args: ['mcp', '--embedded'],
          env: { DEEPCHAT_PLUGIN_ID: 'com.deepchat.plugins.freefall' }
        })
        await client.connect(transport)
        return transport
      }
      const readText = async () => {
        app.stdin.write('read-text\n')
        return Buffer.from((await output.next()).value ?? '', 'base64').toString('utf8')
      }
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
        const transport = await connect(client)
        const observe = async (turn = scope) => {
          const observation = await call('get_window_state', { include_screenshot: true }, turn)
          const id = observation.structuredContent?.snapshot_id
          const image = observation.content.find((item) => item.type === 'image')
          if (typeof id !== 'string' || image?.type !== 'image')
            throw new Error('No fixture snapshot')
          return {
            id,
            pointer: observation._meta?.['deepchat.dev/preview-pointer'],
            pixels: image.data,
            width: Number(observation.structuredContent?.width),
            height: Number(observation.structuredContent?.height)
          }
        }
        const shortcut = (id: string) => call('hotkey', { snapshot_id: id, keys: 'cmd+n' })
        // AppKit publishes its window number before ScreenCaptureKit can enumerate it.
        const first = await vi.waitFor(() => observe(), { timeout: 5000, interval: 100 })
        expect(first.pointer).toEqual({
          snapshot_id: first.id, x: Math.floor(first.width / 2), y: Math.floor(first.height / 2)
        })
        app.stdin.write(`watch-pointer ${transport.pid}\n`)
        expect((await output.next()).value).toBe('watching pointer')
        const resting = JSON.parse((await output.next()).value)
        expect(resting.positions.some((x: number) => Math.abs(x - 0.5) < 0.025)).toBe(true)
        expect(resting.clickRings).toEqual([])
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
        target.window_id = await vi.waitFor(async () => {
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
          return editor.window_id
        }, { timeout: 5000 })
        // The first newline begins a 20-unit Unicode event in the old event encoder.
        const note = 'Freefall 测试标题 123456\n第二段 Mixed English and 中文\r\n结尾。'
        const text = await call('type_text', {
          snapshot_id: (await observe()).id,
          text: note,
          include_screenshot: true
        })
        expect(text.isError).toBeFalsy()
        let expected = note.replace('\r\n', '\n')
        expect(await readText()).toBe(expected)

        // Both MCP clients post to their own fixture PID. No global keyboard events are sent.
        const other = spawn(executable, ['--other-editor'], {
          stdio: ['pipe', 'pipe', 'inherit'],
          timeout: 20000
        })
        const otherClosed = once(other, 'close')
        const otherOutput = createInterface({ input: other.stdout })[Symbol.asyncIterator]()
        const otherClient = new Client({ name: 'freefall-other-window', version: '1' })
        try {
          const ready = /^window (\d+)$/.exec((await otherOutput.next()).value ?? '')
          if (!other.pid || !ready) throw new Error('Missing second fixture window')
          const otherCall = (name: string, args: Record<string, unknown>) =>
            otherClient.callTool({
              name,
              arguments: { pid: other.pid, window_id: Number(ready[1]), ...args },
              _meta: { 'deepchat.dev/scope': 'c'.repeat(64) }
            })
          await connect(otherClient)
          const otherSnapshot = await vi.waitFor(
            async () => {
              const result = await otherCall('get_window_state', { include_screenshot: true })
              const id = result.structuredContent?.snapshot_id
              if (typeof id !== 'string') throw new Error('Missing second editor snapshot')
              return id
            },
            { timeout: 5000 }
          )
          const before = await observe()
          app.stdin.write('decorate\n')
          expect((await output.next()).value).toBe('decorated')
          await vi.waitFor(
            async () => expect((await observe('b'.repeat(64))).pixels !== before.pixels).toBe(true),
            { timeout: 3000 }
          )
          const paragraphs = '\n后台输入。 Verified independent editor. '.repeat(8)
          const otherText = 'Concurrent editor input. '.repeat(8)
          const [background, independent] = await Promise.all([
            call('type_text', {
              snapshot_id: before.id,
              text: paragraphs,
              include_screenshot: true
            }),
            otherCall('type_text', {
              snapshot_id: otherSnapshot,
              text: otherText,
              include_screenshot: true
            })
          ])
          for (const result of [background, independent]) {
            const first = result.content[0]
            expect(result.isError, first?.type === 'text' ? first.text : undefined).toBeFalsy()
            expect(result.structuredContent?.delivery).toMatchObject({ status: 'posted' })
            expect(result.structuredContent?.snapshot_id).toEqual(expect.any(String))
          }
          expected += paragraphs
          expect(await readText()).toBe(expected)
          other.stdin.write('read-text\n')
          expect(
            Buffer.from((await otherOutput.next()).value ?? '', 'base64').toString('utf8')
          ).toBe(otherText)
        } finally {
          other.kill()
          await Promise.all([otherClient.close(), otherClosed])
        }

        for (const [command, response] of [
          ['change-text', 'text changed'],
          ['change-selection', 'selection changed'],
          ['change-focus', 'focus changed']
        ]) {
          const before = await observe()
          app.stdin.write(`${command}\n`)
          expect((await output.next()).value).toBe(response)
          const result = await call('type_text', { snapshot_id: before.id, text: 'stale input' })
          expect(result.isError).toBe(true)
          const reason = command === 'change-focus' ? 'keyboardFocusChanged' : 'editorChanged'
          expect(result.content[0]).toMatchObject({
            text: expect.stringContaining(`(${reason}). No input was posted.`)
          })
          if (command === 'change-text') expected += '!'
          expect(await readText()).toBe(expected)
        }
        app.stdin.write('reset-editor\n')
        expect((await output.next()).value).toBe('editor reset')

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
            const first = result.content[0]
            expect(result.isError, first?.type === 'text' ? first.text : undefined).toBeFalsy()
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

        const clickAt = (
          snapshot: Awaited<ReturnType<typeof observe>>,
          xFraction: number,
          yFraction = 0.5
        ) =>
          call('click', {
            snapshot_id: snapshot.id,
            x: Math.floor(xFraction * snapshot.width),
            y: Math.floor(yFraction * snapshot.height),
            include_screenshot: true
          })
        expect((await clickAt(await observe(), 0.15)).isError).toBeFalsy()
        const next = await observe()
        app.stdin.write(`watch-pointer ${transport.pid}\n`)
        expect((await output.next()).value).toBe('watching pointer')
        expect((await clickAt(next, 0.85)).isError).toBeFalsy()
        const trace = JSON.parse((await output.next()).value)
        expect(trace).toMatchObject({ keptFocus: true, keptPointer: true })
        if (!trace.reduceMotion) {
          expect(trace.positions.some((x: number) => x > 0.2 && x < 0.4)).toBe(true)
          expect(trace.positions.some((x: number) => x > 0.5 && x < 0.75)).toBe(true)
        }
        expect(trace.clickRings.some((x: number) => Math.abs(x - 0.85) < 0.02)).toBe(true)
        expect(trace.positions.at(-1)).toBeCloseTo(0.85, 2)

        const countClicks = async () => {
          app.stdin.write('click-count\n')
          return Number((await output.next()).value)
        }
        const clicksBefore = await countClicks()
        for (const [command, response] of [
          ['decorate', 'decorated'],
          ['undecorate', 'decoration removed']
        ]) {
          const before = await observe()
          app.stdin.write(`${command}\n`)
          expect((await output.next()).value).toBe(response)
          await vi.waitFor(
            async () => expect((await observe('b'.repeat(64))).pixels !== before.pixels).toBe(true),
            { timeout: 3000 }
          )
          const distant = command === 'decorate'
          // The changing orange square is at the top right. The left edge is stable.
          const result = await clickAt(before, distant ? 0.15 : 0.96, 0.26)
          if (distant) {
            expect(result.structuredContent?.delivery).toMatchObject({ status: 'posted' })
          } else {
            expect(result.isError).toBe(true)
            expect(result.content[0]).toMatchObject({
              text: expect.stringContaining('(appearanceChanged). No input was posted.')
            })
          }
          expect(await countClicks()).toBe(clicksBefore + 1)
        }

        for (const inline of [true, false]) {
          const before = await observe()
          const x = Math.floor(before.width * (inline ? 0.35 : 0.65))
          const y = Math.floor(before.height / 2)
          const count = await countClicks()
          app.stdin.write('animate-click\n')
          expect((await output.next()).value).toBe('animation armed')
          const click = await call('click', { snapshot_id: before.id, x, y, include_screenshot: inline })
          expect(click.structuredContent?.delivery).toMatchObject({ status: 'posted' })
          const imageResult = inline ? click : await client.callTool({
            name: 'get_window_state', arguments: { ...target, include_screenshot: true },
            _meta: { 'deepchat.dev/scope': scope, 'deepchat.dev/preview': true }
          })
          expect(imageResult._meta?.['deepchat.dev/preview-click']).toEqual({
            x, y, width: before.width, height: before.height, snapshot_id: before.id
          })
          const image = imageResult.content.find((item) => item.type === 'image')
          if (image?.type !== 'image') throw new Error('Missing post-click observation')
          const pixel = await sharp(Buffer.from(image.data, 'base64'))
            .extract({ left: x, top: y, width: 1, height: 1 }).removeAlpha().raw().toBuffer()
          expect(pixel[1]).toBeGreaterThan(240)
          expect(pixel[0]).toBeLessThan(20)
          if (!inline) expect(imageResult.structuredContent).not.toHaveProperty('snapshot_id')
          expect(await countClicks()).toBe(count + 1)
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

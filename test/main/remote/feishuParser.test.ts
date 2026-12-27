import { describe, expect, it } from 'vitest'
import { FeishuParser } from '@/remote/channels/feishu/feishuParser'

describe('FeishuParser', () => {
  it('replaces mention placeholders inside the text with names', () => {
    const names = ['Bot', 'Li Lei', ...Array(7).fill('Someone'), 'A$&B', '']
    const parse = (text: string) =>
      new FeishuParser().parseEvent({
        event_id: 'evt-1',
        sender: { sender_id: { open_id: 'ou_user' }, sender_type: 'user' },
        message: {
          message_id: 'om_1',
          create_time: '1',
          chat_id: 'oc_group',
          chat_type: 'group',
          message_type: 'text',
          content: JSON.stringify({ text }),
          mentions: names.map((name, index) => ({ key: `@_user_${index + 1}`, name }))
        }
      })

    expect(parse('@_user_1 write to @_user_2, @_user_10 and @_user_2')?.text).toBe(
      'write to @Li Lei, @A$&B and @Li Lei'
    )
    expect(parse('@_user_1 ask @_user_11 or @_user_99')?.text).toBe('ask @_user_11 or @_user_99')
    expect(parse('@_user_1 /new notes for @_user_2')?.command).toEqual({
      name: 'new',
      args: 'notes for @Li Lei'
    })
  })

  it('strips leading bot mentions and falls back to root_id for topics', () => {
    const parser = new FeishuParser()

    const parsed = parser.parseEvent(
      {
        event_id: 'evt-2',
        sender: {
          sender_id: {
            open_id: 'ou_user'
          },
          sender_type: 'user'
        },
        message: {
          message_id: 'om_2',
          create_time: '1',
          root_id: 'omt_topic',
          chat_id: 'oc_group',
          chat_type: 'group',
          message_type: 'text',
          content: JSON.stringify({
            text: '<at user_id="ou_bot">Bot</at> hello there'
          }),
          mentions: [
            {
              key: '@_user_1',
              id: {
                open_id: 'ou_bot'
              },
              name: 'Bot'
            }
          ]
        }
      },
      'ou_bot'
    )

    expect(parsed).toEqual(
      expect.objectContaining({
        chatType: 'group',
        threadId: 'omt_topic',
        text: 'hello there',
        mentionedBot: true
      })
    )
  })

  const parsePost = (content: unknown, mentionedBot = true) =>
    new FeishuParser().parseEvent(
      {
        event_id: 'evt-post',
        sender: { sender_id: { open_id: 'ou_user' }, sender_type: 'user' },
        message: {
          message_id: 'om_post',
          create_time: '1',
          chat_id: 'oc_group',
          chat_type: 'group',
          message_type: 'post',
          content: JSON.stringify(content),
          mentions: mentionedBot
            ? [{ key: '@_user_1', id: { open_id: 'ou_bot' }, name: 'Bot' }]
            : []
        }
      },
      'ou_bot'
    )

  it('reads the text and images of rich text messages', () => {
    const parsed = parsePost({
      title: 'Bug report',
      content: [
        [
          { tag: 'at', user_id: '@_user_1', user_name: 'Bot', style: [] },
          { tag: 'text', text: ' please ', style: [] },
          { tag: 'text', text: 'fix', style: ['bold'] },
          { tag: 'text', text: ' this, see ', style: [] },
          { tag: 'a', text: 'the log', href: 'https://example.com/log', style: [] },
          { tag: 'emotion', emoji_type: 'SMILE' }
        ],
        [],
        [{ tag: 'img', image_key: 'img_1' }],
        [{ tag: 'code_block', language: 'PYTHON', text: 'def run():\n    pass\n' }],
        [{ tag: 'hr' }],
        [
          { tag: 'a', text: 'https://example.com', href: 'https://example.com' },
          { tag: 'img', image_key: 'img_2' }
        ]
      ]
    })

    expect(parsed?.text).toBe(
      [
        'Bug report',
        'please fix this, see [the log](https://example.com/log)[SMILE]',
        '',
        '```python',
        'def run():',
        '    pass',
        '```',
        '---',
        'https://example.com'
      ].join('\n')
    )
    expect(parsed?.mentionedBot).toBe(true)
    expect(parsed?.command).toBeNull()
    expect(parsed?.attachments).toEqual(
      ['img_1', 'img_2'].map((key) => ({
        id: key,
        filename: key,
        resourceKey: key,
        resourceType: 'image'
      }))
    )
  })

  it('reads commands and image-only rich text messages', () => {
    const at = { tag: 'at', user_id: '@_user_1', user_name: 'Bot' }

    expect(
      parsePost({ title: '', content: [[at, { tag: 'text', text: ' /model gpt' }]] })?.command
    ).toEqual({ name: 'model', args: 'gpt' })
    expect(
      parsePost({ title: '', content: [[at], [{ tag: 'img', image_key: 'img_1' }]] })
    ).toMatchObject({ text: '', attachments: [{ resourceKey: 'img_1' }] })
  })

  it('removes only leading mention elements from rich text messages', () => {
    const at = { tag: 'at', user_id: '@_user_1', user_name: 'Bot' }
    const text = (value: string) => ({ tag: 'text', text: value })
    const parse = (...content: unknown[][]) => parsePost({ title: '', content })

    expect(parse([text('@scope/stop')])).toMatchObject({ text: '@scope/stop', command: null })
    expect(parse([at, text(' @scope/stop')])).toMatchObject({ text: '@scope/stop', command: null })
    expect(parse([at, text('hello')])?.text).toBe('hello')
    expect(parse([text(' '), at, text(' '), at], [at, text(' /status')])?.command).toEqual({
      name: 'status',
      args: ''
    })
    expect(parse([{ tag: 'img', image_key: 'img_1' }], [at, text(' /status')])).toMatchObject({
      command: { name: 'status' },
      attachments: [{ resourceKey: 'img_1' }]
    })
    expect(
      parse([
        at,
        text(' ask '),
        { tag: 'at', user_id: '@_user_2', user_name: 'Li Lei' },
        text(' or '),
        { tag: 'at', user_id: '@_user_3', user_name: '' }
      ])?.text
    ).toBe('ask @Li Lei or @_user_3')
  })

  it.each([
    {},
    { title: '', content: [[]] },
    { content: 'text' },
    { content: [null, [null, 'text', { tag: 'img' }], [{ tag: 'at', user_id: '@_user_1' }]] }
  ])('ignores rich text messages without content: %j', (content) => {
    expect(parsePost(content)).toBeNull()
  })
})

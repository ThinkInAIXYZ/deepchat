import { mountMarkdown } from './markdown.js'
import './chat.css'

const models = [
  { name: 'Claude Sonnet 4.5', provider: 'Anthropic' },
  { name: 'GPT-5', provider: 'OpenAI' },
  { name: 'DeepSeek V3', provider: 'DeepSeek' }
]
const scenarios = {
  chat: {
    title: '交互设计评审',
    request: '看一下工作区里的界面规范，整理出这次设计评审的重点。',
    answer:
      '## 界面层级与交互状态\n\n这轮可以先检查聊天输入框，再用同样的标准走一遍设置表单。\n\n- **主操作**：发送按钮使用强调色，附件和模型选择沿用正文色。\n- **键盘焦点**：按 Tab 进入每个控件时，都应看得见焦点边框。\n- **表面层级**：用 `--surface` 区分输入区和页面背景，用细线收边。',
    artifact: true
  },
  'chat/tokens': {
    title: '主题令牌整理',
    request: '哪些颜色应该跟随应用主题？',
    answer:
      '## 按语义分配颜色\n\n| 令牌 | 使用位置 |\n| --- | --- |\n| `--surface` | 卡片、菜单与对话框 |\n| `--line` | 控件边界与区域分隔 |\n| `--primary` | 发送、保存等主操作 |',
    artifact: true
  },
  'chat/providers': {
    title: '供应商配置',
    request: '帮我检查一下模型供应商的表单状态。',
    answer:
      '## 配置表单的三种状态\n\n1. **待配置**。表单显示模型名称和服务地址。\n2. **验证中**。提交按钮显示进度，保留已填写的值。\n3. **可用**。显示服务名称和最近一次验证时间。\n\n> 在设置窗口中可以对照这些状态。'
  }
}
const sessions = new Map()
const changes = new EventTarget()
let nextSession = 1
const focusCards = ['列一份键盘验收清单', '看看令牌在暗色里的效果']
const sourceFiles = ['tokens.css', 'Composer.vue']

function getSession(route) {
  if (sessions.has(route)) return sessions.get(route)
  const scenario = scenarios[route]
  const session = {
    title: scenario?.title || '新对话',
    model: models[0].name,
    draft: '',
    files: [],
    queue: [],
    messages: scenario
      ? [
          { role: 'user', text: scenario.request },
          {
            role: 'assistant',
            text: scenario.answer,
            review: Boolean(scenario.artifact),
            model: models[0].name
          }
        ]
      : [],
    current: null,
    tool: false,
    notes: {},
    scroll: null
  }
  sessions.set(route, session)
  return session
}

function mockReply(prompt, files) {
  if (/代码|css|令牌|token|暗色/i.test(prompt))
    return '## 主题令牌\n\n控件从同一组语义变量读取颜色。切换主题时，输入区和侧栏会一起更新。\n\n```css\n.composer {\n  color: var(--text);\n  background: var(--surface);\n  border: 1px solid var(--line);\n}\n```'
  if (/键盘|焦点|验收|检查/.test(prompt))
    return '## 键盘验收清单\n\n| 操作 | 预期反馈 |\n| --- | --- |\n| Tab | 焦点顺次进入输入框与工具栏 |\n| Enter | 提交当前消息 |\n| Escape | 关闭浮层并返回触发按钮 |\n\n再切换一次暗色外观，确认焦点边框仍清晰可见。'
  if (files.length)
    return '## 附件已加入上下文\n\n可以先核对文件名与格式，再检查附件托盘在窄窗口中的换行。此会话使用模拟数据，附件内容只保留在你的设备上。'
  return '## 评审记录\n\n可以从主操作、焦点和反馈三个位置检查这次调整。\n\n- **主操作**：确认当前步骤只有一个最醒目的按钮。\n- **焦点**：用 Tab 走完输入与设置流程。\n- **反馈**：对照执行中、完成和失败时的文字。'
}

function notify(session, action) {
  changes.dispatchEvent(new CustomEvent('change', { detail: { session, action } }))
}
function startReply(session, text, files, replaceIndex) {
  const reply = { role: 'assistant', text: '', model: session.model, running: true }
  if (replaceIndex === undefined)
    session.messages.push({ role: 'user', text: text || '请查看附件。', files }, reply)
  else session.messages[replaceIndex] = reply
  const result = mockReply(text, files)
  const timer = window.setInterval(() => {
    reply.text = result.slice(0, reply.text.length + 5)
    if (reply.text === result) {
      clearInterval(timer)
      session.current = null
      reply.running = false
      notify(session, 'finish')
    } else notify(session, 'tick')
  }, 90)
  session.current = { timer, reply }
  notify(session, 'send')
}

export function mountChat(host, ui, route = 'chat') {
  const session = getSession(route)
  const { icon, escape: esc } = ui
  const listeners = new AbortController()
  const rendered = new Map()
  let popup = '',
    trigger = null,
    stickToBottom = session.scroll?.stickToBottom ?? Boolean(session.current),
    cleanDialog = null
  const title = (text) => ui.title?.(text)
  title(session.title)
  const act = (key, label, glyph, size = 15) =>
    `<button type="button" class="ct-iconbtn" data-ct="${key}" title="${esc(label)}" aria-label="${esc(label)}">${icon(glyph, size)}</button>`
  const option = (key, name, glyph, suffix = '') =>
    `<button type="button" class="ct-option" data-ct="${key}">${icon(glyph, 15)}<span>${esc(name)}</span>${suffix}</button>`
  host.innerHTML = `<section class="ct-chat" aria-label="${esc(session.title)}">
    <div class="ct-utilities"><span class="ct-date"></span><span class="ct-rule"></span>${act('search', '搜索会话消息', 'search')}${act('minimap', '消息导航', 'list-tree')}</div>
    <div class="ct-scroll" tabindex="-1"><div class="ct-thread"></div></div>
    <div class="ct-compose-zone"><div class="ct-queue"></div><div class="ct-composer"><div class="ct-files"></div>
      <textarea class="ct-input" rows="2" aria-label="消息内容" placeholder="输入消息，@ 引用文件，/ 查看指令…"></textarea>
      <div class="ct-toolbar"><div class="ct-left">${act('attachments', '添加附件', 'plus', 17)}<button class="ct-tools" data-ct="tools" type="button">${icon('sliders-horizontal', 14)}<span>工具</span></button><span class="ct-separator"></span><button type="button" class="ct-model" data-ct="model"><span></span>${icon('chevron-down', 13)}</button></div><div class="ct-right">${act('context', '上下文用量', 'circle-gauge', 16)}<button type="button" class="ct-send" data-ct="send"></button></div></div>
      </div><div class="ct-status"><span class="ct-status-name">${icon('folder-open', 12)}<span>deepchat-ui</span></span><span><kbd>↵</kbd> 发送 <i>·</i> <kbd>Shift ↵</kbd> 换行</span></div></div>
    <input class="ct-file-input" type="file" multiple hidden><div class="ct-pop" hidden></div></section>`
  const root = host.querySelector('.ct-chat')
  const get = (selector) => root.querySelector(selector)
  const thread = get('.ct-thread'),
    scroll = get('.ct-scroll'),
    input = get('.ct-input'),
    pop = get('.ct-pop')
  input.value = session.draft

  function swatchPreview() {
    const swatches = [
      ['面板', '--surface'],
      ['分隔线', '--line'],
      ['强调色', '--primary'],
      ['正文', '--text']
    ]
    return `<button type="button" class="ct-artifact" data-ct="artifact"><span class="ct-file-art">${icon('braces', 20)}</span><span class="ct-art-title"><strong>界面颜色令牌</strong><small>tokens.css <b>·</b> CSS</small></span><span class="ct-swatches">${swatches.map(([name, color]) => `<i title="${name}" style="--chip:var(${color})"></i>`).join('')}</span>${icon('arrow-up-right', 14)}</button>`
  }
  function toolsPreview(index) {
    return `<details class="ct-event" ${session.notes['tool' + index] ? 'open' : ''} data-note="tool${index}"><summary>${icon('folder-search', 14)}<span>已读取 2 份文件</span><small>0.94 s</small>${icon('chevron-right', 13)}</summary><div>${sourceFiles.map((name, i) => `<button data-ct="source-${i}" type="button">${icon('file-text', 13)} ${name}</button>`).join('')}<button data-ct="thinking" type="button">${icon('brain', 13)} 思考过程</button></div></details>`
  }
  function headerFor(message, index) {
    return `<div class="ct-author"><span class="ct-avatar">${icon('layers-3', 16)}</span><strong>DeepChat</strong><span class="ct-author-model">${esc(message.model)}</span>${message.stopped ? '<span class="ct-stopped">已停止</span>' : ''}</div>${message.review ? toolsPreview(index) : ''}`
  }
  function renderThread() {
    for (const renderer of rendered.values()) renderer.destroy()
    rendered.clear()
    get('.ct-date').textContent = session.messages.length ? '今天' : '新对话'
    if (!session.messages.length) {
      thread.innerHTML = `<div class="ct-empty"><div class="ct-empty-mark">${icon('messages-square', 28)}</div><h2>从哪里开始？</h2><div class="ct-starters">${focusCards.map((text, i) => `<button data-ct="starter-${i}" type="button">${icon(i ? 'palette' : 'list-checks', 16)}${text}</button>`).join('')}</div></div>`
      return
    }
    thread.innerHTML = session.messages
      .map((m, i) =>
        m.role === 'user'
          ? `<article class="ct-user" id="ct-message-${i}" aria-label="你的消息"><p>${esc(m.text)}</p>${m.files?.length ? `<span>${icon('paperclip', 13)} ${m.files.map((f) => esc(f.name)).join('、')}</span>` : ''}</article>`
          : `<article class="ct-assistant" id="ct-message-${i}" aria-label="DeepChat 回复">${headerFor(m, i)}<div class="ct-md" data-message="${i}"></div>${m.review ? swatchPreview() : ''}<div class="ct-actions">${act('copy-' + i, '复制回复', 'copy', 14)}${act('reference-' + i, '查看消息来源', 'book-open', 14)}${act('more-' + i, '更多消息操作', 'ellipsis', 16)}${m.running ? '<span class="ct-generating" role="status">正在生成…</span>' : ''}</div></article>`
      )
      .join('')
    for (const node of thread.querySelectorAll('[data-message]')) {
      const i = Number(node.dataset.message),
        msg = session.messages[i]
      rendered.set(i, mountMarkdown(node, msg.text, { final: !msg.running }))
    }
  }
  function syncComposer() {
    const files = get('.ct-files')
    files.innerHTML = session.files
      .map(
        (f, i) =>
          `<span class="ct-attachment">${icon('file-text', 13)}<span>${esc(f.name)}</span>${act('dropfile-' + i, '移除附件 ' + f.name, 'x', 12)}</span>`
      )
      .join('')
    const queue = get('.ct-queue')
    if (session.queue.length) {
      if (!queue.firstElementChild) {
        queue.innerHTML = `<button type="button" data-ct="queue">${icon('list-ordered', 14)}<span>待发送队列</span><b></b>${icon('chevron-up', 12)}</button>`
      }
      queue.querySelector('b').textContent = session.queue.length
    } else queue.replaceChildren()
    get('.ct-model span').textContent = session.model
    const send = get('.ct-send')
    send.setAttribute('aria-label', session.current ? '停止生成' : '发送消息')
    send.title = send.getAttribute('aria-label')
    send.innerHTML = icon(session.current ? 'square' : 'arrow-up', 17)
    send.disabled = !session.current && !input.value.trim() && !session.files.length
    get('.ct-tools').setAttribute('aria-pressed', String(session.tool))
    input.style.height = 'auto'
    input.style.height = Math.min(Math.max(input.scrollHeight, 42), 115) + 'px'
  }
  function follow() {
    if (stickToBottom) scroll.scrollTop = scroll.scrollHeight
  }
  function handleChange(e) {
    if (e.detail.session !== session) return
    if (e.detail.action === 'tick') {
      const i = session.messages.indexOf(session.current.reply)
      rendered.get(i)?.update(session.current.reply.text, { final: false })
    } else {
      renderThread()
      syncComposer()
    }
    requestAnimationFrame(follow)
  }
  function closePop(focus = false) {
    if (trigger?.isConnected) {
      trigger.removeAttribute('aria-expanded')
      if (focus) trigger.focus()
    }
    pop.hidden = true
    popup = ''
    trigger = null
  }
  function placePop() {
    if (!popup || !trigger?.isConnected) return
    const r = root.getBoundingClientRect(),
      t = trigger.getBoundingClientRect()
    const left = Math.min(Math.max(8, t.left - r.left), r.width - pop.offsetWidth - 8)
    const top =
      t.bottom - r.top + 5 + pop.offsetHeight < r.height - 5
        ? t.bottom - r.top + 5
        : t.top - r.top - 5 - pop.offsetHeight
    pop.style.left = Math.max(5, left) + 'px'
    pop.style.top = Math.max(5, top) + 'px'
  }
  function openPop(key, button, html) {
    if (popup === key) {
      closePop(true)
      return
    }
    closePop()
    popup = key
    trigger = button
    trigger.setAttribute('aria-expanded', 'true')
    pop.innerHTML = html
    pop.hidden = false
    placePop()
    const auto = pop.querySelector('input,button')
    if (auto) auto.focus({ preventScroll: true })
  }
  function resultList(query, navigation = false) {
    return (
      session.messages
        .flatMap((msg, i) => {
          if (!navigation && !msg.text.toLowerCase().includes(query.trim().toLowerCase())) return []
          return option(
            'jump-' + i,
            msg.text
              .replace(/[#*`\n]/g, ' ')
              .trim()
              .slice(0, 32),
            msg.role === 'user' ? 'user-round' : 'layers-3'
          )
        })
        .join('') || '<p class="ct-pop-copy">没有匹配的消息</p>'
    )
  }
  function openQueue(button) {
    openPop(
      'queue',
      button,
      `<strong class="ct-pop-title">待发送队列</strong>${session.queue.map((q, i) => `<div class="ct-queued" draggable="true" data-queue-index="${i}"><span>${esc(q.text || '附件')}</span>${i ? act('earlier-' + i, '上移', 'arrow-up') : ''}${act('resume-' + i, '发送此项', 'send')}${act('discard-' + i, '移除', 'x')}</div>`).join('')}`
    )
  }
  function stop() {
    if (!session.current) return
    clearInterval(session.current.timer)
    session.current.reply.running = false
    session.current.reply.stopped = true
    if (!session.current.reply.text) session.current.reply.text = '生成已停止。'
    session.current = null
    notify(session, 'finish')
  }
  function submit() {
    const text = input.value.trim()
    if (!text && !session.files.length) return
    const files = session.files.slice()
    session.files = []
    input.value = session.draft = ''
    closePop()
    if (session.current) {
      session.queue.push({ text, files })
      syncComposer()
      ui.toast('已加入待发送队列')
      return
    }
    sendMessage(text, files)
  }
  function sendMessage(text, files) {
    stickToBottom = true
    if (route === 'new') {
      const next = 'chat/session-' + nextSession++
      session.title = text.slice(0, 20) || '附件评审'
      sessions.set(next, session)
      sessions.delete('new')
      startReply(session, text, files)
      ui.go(next)
    } else startReply(session, text, files)
  }

  function dialog(name, html, done) {
    closePop(true)
    cleanDialog?.()
    const el = document.createElement('dialog')
    el.className = 'ct-dialog'
    el.setAttribute('aria-label', name)
    el.innerHTML = `<header><h2>${esc(name)}</h2><button type="button" data-ct-dismiss aria-label="关闭">${icon('x', 16)}</button></header>${html}`
    root.append(el)
    el.showModal()
    const close = () => {
      el.close()
      el.remove()
      cleanDialog = null
    }
    cleanDialog = close
    el.addEventListener(
      'close',
      () => {
        el.remove()
        cleanDialog = null
      },
      { once: true }
    )
    el.addEventListener('click', (e) => {
      const choice = e.target.closest('[data-choice]')
      if (choice) {
        done?.(choice.dataset.choice, el)
        close()
      } else if (e.target === el || e.target.closest('[data-ct-dismiss]')) close()
    })
  }
  function click(e) {
    const b = e.target.closest('[data-ct]')
    if (!b) {
      if (!pop.contains(e.target)) closePop()
      return
    }
    const key = b.dataset.ct,
      [action, raw] = key.split('-'),
      i = Number(raw)
    if (key === 'model')
      openPop(
        key,
        b,
        `<strong class="ct-pop-title">选择模型</strong>${models.map((m, j) => option('pick-' + j, m.name, 'box', `<small>${m.provider}</small>${session.model === m.name ? icon('check', 13) : ''}`)).join('')}`
      )
    else if (action === 'pick') {
      session.model = models[i].name
      closePop(true)
      syncComposer()
    } else if (key === 'attachments')
      openPop(
        key,
        b,
        option('browse', '选择本地文件', 'paperclip') +
          option('fixture', '添加示例附件', 'file-text')
      )
    else if (key === 'browse') {
      closePop()
      get('.ct-file-input').click()
    } else if (key === 'fixture') {
      session.files.push({ name: 'review-notes.md' })
      closePop()
      syncComposer()
      input.focus()
    } else if (action === 'dropfile') {
      session.files.splice(i, 1)
      syncComposer()
      input.focus()
    } else if (key === 'tools')
      openPop(
        key,
        b,
        `<strong class="ct-pop-title">会话工具</strong>${option('enable', session.tool ? '停用工作区工具' : '启用工作区工具', 'wrench', session.tool ? icon('check', 13) : '')}${option('approval', '查看权限请求', 'shield-check')}${option('question', '查看工具提问', 'message-circle-question')}${option('queuedemo', '加入待发送示例', 'list-plus')}${option('voice', '语音输入示例', 'mic')}`
      )
    else if (key === 'enable') {
      session.tool = !session.tool
      closePop(true)
      syncComposer()
      ui.toast(session.tool ? '已启用工作区工具' : '已停用工作区工具')
    } else if (key === 'approval')
      dialog(
        '工具权限请求',
        `<p>工作区工具请求在 <code>deepchat-ui</code> 中写入评审摘要。</p><footer><button data-choice="no">拒绝</button><button class="ct-primary" data-choice="yes">允许本次</button></footer>`,
        (choice) => ui.toast(choice === 'yes' ? '本次模拟请求已批准' : '已拒绝模拟请求')
      )
    else if (key === 'question')
      dialog(
        '选择评审范围',
        '<fieldset><legend>先检查哪个场景？</legend><label><input type="radio" name="ct-scope" value="聊天输入" checked> 聊天输入</label><label><input type="radio" name="ct-scope" value="设置表单"> 设置表单</label></fieldset><footer><button data-ct-dismiss>取消</button><button class="ct-primary" data-choice="ok">提交回答</button></footer>',
        (_, el) => ui.toast('已选择' + el.querySelector('input:checked').value)
      )
    else if (key === 'voice')
      dialog(
        '语音输入示例',
        '<p>模拟转写结果</p><blockquote>检查一下窄窗口里的模型切换。</blockquote><footer><button data-ct-dismiss>取消</button><button class="ct-primary" data-choice="insert">插入草稿</button></footer>',
        () => {
          input.value = session.draft = (input.value + ' 检查一下窄窗口里的模型切换。').trim()
          syncComposer()
        }
      )
    else if (key === 'queuedemo') {
      session.queue.push({ text: focusCards[session.queue.length % focusCards.length], files: [] })
      closePop(true)
      syncComposer()
    } else if (key === 'queue') openQueue(b)
    else if (['earlier', 'discard', 'resume'].includes(action)) {
      if (action === 'resume' && session.current) {
        ui.toast('当前回复生成后可发送队列消息')
        return
      }
      const [q] = session.queue.splice(i, 1)
      if (action === 'earlier') session.queue.splice(i - 1, 0, q)
      closePop()
      syncComposer()
      if (action === 'resume') sendMessage(q.text, q.files)
      else if (session.queue.length) openQueue(get('[data-ct="queue"]'))
    } else if (key === 'search')
      openPop(
        key,
        b,
        `<label class="ct-pop-title" for="ct-find">搜索本会话</label><input id="ct-find" type="search" placeholder="输入关键词"><div class="ct-results">${resultList('')}</div>`
      )
    else if (key === 'minimap') {
      const total = session.messages.length
      const position = session.messages.findIndex((_, index) => get('#ct-message-' + index).getBoundingClientRect().bottom > scroll.getBoundingClientRect().top)
      const scrubber = total > 1 ? `<input type="range" aria-label="消息位置" aria-valuetext="第 ${position + 1} 条消息" min="0" max="${total - 1}" value="${Math.max(0, position)}" data-ct-scrubber>` : ''
      openPop(key, b, `<strong class="ct-pop-title">消息导航</strong>${scrubber}${resultList('', true)}`)
    }
    else if (action === 'jump') {
      closePop(true)
      get('#ct-message-' + i).scrollIntoView({ block: 'center', behavior: 'instant' })
      stickToBottom = false
    } else if (key === 'send') {
      if (session.current) stop()
      else submit()
    } else if (key === 'context')
      openPop(
        key,
        b,
        `<strong class="ct-pop-title">上下文用量</strong><p class="ct-pop-copy">${(12.4 + session.messages.length * 0.3).toFixed(1)}k / 200k tokens</p><progress aria-label="上下文用量" max="200" value="${12.4 + session.messages.length * 0.3}"></progress>`
      )
    else if (key === 'thinking')
      dialog(
        '思考过程',
        '<p>先读取配色令牌，再从交互规范中提取与焦点、层级和状态有关的条目。</p><footer><button data-ct-dismiss>关闭</button></footer>'
      )
    else if (key === 'artifact' || action === 'source') {
      closePop()
      ui.go('workspace/files/' + (sourceFiles[i] || sourceFiles[0]))
    } else if (action === 'reference')
      openPop(
        key,
        b,
        `<strong class="ct-pop-title">消息来源</strong>${session.messages[i].review ? sourceFiles.map((f, n) => option('source-' + n, f, 'file-text')).join('') : '<p class="ct-pop-copy">此条回复使用模拟会话内容。</p>'}`
      )
    else if (action === 'copy') {
      closePop()
      const copyFallback = () => ui.toast('浏览器未允许复制，请选中文本复制')
      if (navigator.clipboard?.writeText) {
        navigator.clipboard.writeText(session.messages[i].text).then(
          () => ui.toast('已复制回复'),
          copyFallback
        )
      } else copyFallback()
    } else if (action === 'more')
      openPop(
        key,
        b,
        option('retry-' + i, '重新生成示例回复', 'rotate-ccw') +
          option('thinking', '查看思考过程', 'brain')
      )
    else if (action === 'retry') {
      closePop()
      if (session.current) {
        ui.toast('请先停止当前回复')
        return
      }
      const user = session.messages[i - 1]
      startReply(session, user?.text || '继续评审', user?.files || [], i)
    } else if (action === 'starter') {
      input.value = session.draft = focusCards[i]
      syncComposer()
      input.focus()
    } else if (key === 'mention' || key === 'command') {
      input.value = session.draft =
        key === 'mention' ? input.value.replace(/@$/, '@tokens.css ') : '列一份键盘验收清单'
      closePop()
      syncComposer()
      input.focus()
    }
  }

  const on = (target, type, fn, extra = {}) =>
    target.addEventListener(type, fn, { ...extra, signal: listeners.signal })
  on(root, 'click', click)
  on(document, 'pointerdown', (e) => {
    if (popup && !root.contains(e.target)) closePop()
  })
  on(
    root,
    'toggle',
    (e) => {
      if (e.target.dataset.note) session.notes[e.target.dataset.note] = e.target.open
    },
    { capture: true }
  )
  on(window, 'resize', placePop)
  on(scroll, 'scroll', () => {
    stickToBottom = scroll.scrollHeight - scroll.clientHeight - scroll.scrollTop < 40
    if (popup && thread.contains(trigger)) closePop()
  })
  on(root, 'keydown', (e) => {
    if (e.key === 'Escape' && popup) {
      e.preventDefault()
      e.stopPropagation()
      closePop(true)
      return
    }
    if (
      popup === 'suggestions' &&
      e.target === input &&
      !e.isComposing &&
      ['Enter', 'ArrowDown'].includes(e.key)
    ) {
      e.preventDefault()
      const suggestion = pop.querySelector('button')
      e.key === 'Enter' ? suggestion?.click() : suggestion?.focus()
      return
    }
    if (
      e.key === 'Enter' &&
      e.target === input &&
      !e.shiftKey &&
      !e.isComposing &&
      e.keyCode !== 229
    ) {
      e.preventDefault()
      submit()
      return
    }
    if (
      pop.contains(e.target) &&
      !e.target.hasAttribute('data-ct-scrubber') &&
      ['ArrowDown', 'ArrowUp'].includes(e.key)
    ) {
      const buttons = Array.from(pop.querySelectorAll('button')),
        position = buttons.indexOf(e.target)
      if (buttons.length) {
        e.preventDefault()
        buttons[
          (position + (e.key === 'ArrowDown' ? 1 : -1) + buttons.length) % buttons.length
        ].focus()
      }
    }
  })
  on(input, 'input', () => {
    session.draft = input.value
    syncComposer()
    if (input.value.endsWith('@') || input.value === '/') {
      const mention = input.value.endsWith('@')
      openPop(
        'suggestions',
        input,
        option(
          mention ? 'mention' : 'command',
          mention ? 'tokens.css' : '键盘验收清单',
          mention ? 'file-text' : 'list-checks'
        )
      )
      input.focus()
    } else if (popup === 'suggestions') closePop()
  })
  let draggedQueueIndex = null
  on(pop, 'dragstart', (e) => {
    const item = e.target.closest('[data-queue-index]')
    if (!item) return
    draggedQueueIndex = Number(item.dataset.queueIndex)
    e.dataTransfer.effectAllowed = 'move'
    e.dataTransfer.setData('text/plain', session.queue[draggedQueueIndex].text)
  })
  on(pop, 'dragover', (e) => {
    if (draggedQueueIndex !== null && e.target.closest('[data-queue-index]')) e.preventDefault()
  })
  on(pop, 'drop', (e) => {
    const target = e.target.closest('[data-queue-index]')
    if (!target || draggedQueueIndex === null) return
    e.preventDefault()
    const [item] = session.queue.splice(draggedQueueIndex, 1)
    session.queue.splice(Number(target.dataset.queueIndex), 0, item)
    draggedQueueIndex = null
    closePop()
    openQueue(get('[data-ct="queue"]'))
  })
  on(pop, 'dragend', () => { draggedQueueIndex = null })
  on(pop, 'input', (e) => {
    if (e.target.hasAttribute('data-ct-scrubber')) {
      const position = Number(e.target.value)
      e.target.setAttribute('aria-valuetext', `第 ${position + 1} 条消息`)
      get('#ct-message-' + position).scrollIntoView({block: 'center', behavior: 'instant'})
      stickToBottom = false
    } else if (e.target.id === 'ct-find') {
      get('.ct-results').innerHTML = resultList(e.target.value)
      placePop()
    }
  })
  function addFiles(list) {
    for (const file of list) session.files.push({ name: file.name })
    syncComposer()
    input.focus()
  }
  on(input, 'paste', (e) => {
    if (e.clipboardData?.files.length) {
      e.preventDefault()
      addFiles(e.clipboardData.files)
    }
  })
  on(get('.ct-file-input'), 'change', (e) => {
    addFiles(e.target.files)
    e.target.value = ''
  })
  on(get('.ct-composer'), 'dragover', (e) => {
    if (e.dataTransfer.types.includes('Files')) {
      e.preventDefault()
      get('.ct-composer').classList.add('ct-drag')
    }
  })
  on(get('.ct-composer'), 'dragleave', (e) => {
    if (!get('.ct-composer').contains(e.relatedTarget))
      get('.ct-composer').classList.remove('ct-drag')
  })
  on(get('.ct-composer'), 'drop', (e) => {
    if (e.dataTransfer.files.length) {
      e.preventDefault()
      get('.ct-composer').classList.remove('ct-drag')
      addFiles(e.dataTransfer.files)
    }
  })
  on(changes, 'change', handleChange)
  renderThread()
  syncComposer()
  const restoreFrame = requestAnimationFrame(() => {
    if (stickToBottom) follow()
    else scroll.scrollTop = session.scroll?.top ?? 0
  })
  return () => {
    cancelAnimationFrame(restoreFrame)
    session.scroll = { top: scroll.scrollTop, stickToBottom }
    listeners.abort()
    cleanDialog?.()
    for (const renderer of rendered.values()) renderer.destroy()
  }
}

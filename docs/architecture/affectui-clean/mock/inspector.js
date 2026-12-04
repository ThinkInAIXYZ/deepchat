import './inspector.css'
import { mountMarkdown } from './markdown.js'

const files = [
  {
    name: 'tokens.css',
    path: 'styles',
    icon: 'braces',
    type: 'CSS',
    lines: [
      '/* DeepChat · 界面设计令牌 */',
      ':root {',
      '  --control-height: 32px;',
      '  --control-gap: 8px;',
      '  --sidebar-width: 240px;',
      '  --inspector-width: 272px;',
      '}',
      '',
      '.composer {',
      '  background: var(--surface);',
      '  border: 1px solid var(--line);',
      '  border-radius: var(--radius);',
      '}',
      '',
      '.composer:focus-within {',
      '  outline: 2px solid var(--accent);',
      '  outline-offset: 2px;',
      '}'
    ]
  },
  {
    name: 'Composer.vue',
    path: 'components',
    icon: 'file-code-2',
    type: 'Vue',
    lines: [
      '<template>',
      '  <form class="composer" @submit.prevent="send">',
      '    <AttachmentShelf :files="attachments" />',
      '    <ChatEditor v-model="draft" />',
      '    <footer class="composer-actions">',
      '      <ModelPicker v-model="model" />',
      '      <SendButton :disabled="!draft.trim()" />',
      '    </footer>',
      '  </form>',
      '</template>'
    ]
  },
  {
    name: 'review.md',
    path: 'notes',
    icon: 'file-text',
    type: 'Markdown',
    lines: [
      '## 交互设计评审',
      '',
      '本轮检查输入区、工具反馈和工作区文件浏览的衔接。',
      '',
      '### 观察记录',
      '',
      '- 附件、草稿和发送动作共享同一输入表面。',
      '- 没有工具运行时，侧栏仍可查看本轮引用。',
      '- 用键盘操作可辨认焦点、当前文件和禁用状态。',
      '',
      '| 检查项 | 建议 |',
      '| --- | --- |',
      '| 编辑区 | 为两行输入预留空间 |',
      '| 控件高度 | 32px |',
      '',
      '> 下次走查时，以窄窗口重新验证工具栏。'
    ]
  }
]

const references = [
  { title: '输入区与附件', location: 'review.md · 观察记录', excerpt: '附件、草稿和发送动作共享同一输入表面。', icon: 'quote' },
  { title: '控件尺寸', location: 'tokens.css · 第 3 行', excerpt: '--control-height: 32px;', icon: 'braces' }
]

const events = [
  { name: '读取设计令牌', tool: 'read_file', file: 'styles/tokens.css', time: '14:32:04', span: '428 ms', icon: 'braces', detail: '读取 18 行 CSS，提取控件高度、间距和侧栏宽度。' },
  { name: '检查输入组件', tool: 'read_file', file: 'components/Composer.vue', time: '14:32:05', span: '513 ms', icon: 'file-code-2', detail: '检查输入区与附件、模型选择和发送操作的顺序。' },
  { name: '汇总走查记录', tool: 'write_file', file: 'notes/review.md', time: '14:32:07', span: '186 ms', icon: 'file-pen-line', detail: '已生成三条观察记录以及两项验收建议。' }
]

const areaLinks = [
  ['files', 'folder-tree', '文件'], ['diff', 'git-compare', '更改'],
  ['terminal', 'terminal', '终端'], ['browser', 'globe', '浏览器'], ['mcp', 'panels-top-left', 'MCP 应用'],
  ['agents', 'workflow', '委派'], ['tape', 'list-tree', 'Tape'], ['trace', 'activity', 'Trace'], ['approval', 'shield-check', '审批']
]

function button(text, attrs, className = '') {
  return `<button type="button" class="wx-button ${className}" ${attrs}>${text}</button>`
}

function section(title, content, count) {
  return `<section class="wx-section"><h3>${title}${count === undefined ? '' : `<small>${count}</small>`}</h3>${content}</section>`
}

function glyph(ui, name) {
  return `<span class="wx-glyph">${ui.icon(name, 15)}</span>`
}

function fileItem(ui, file) {
  return button(`${glyph(ui, file.icon)}<span><strong>${file.name}</strong><small>${file.path}/</small></span>${ui.icon('chevron-right', 13)}`, `data-route="workspace/files/${file.name}"`, 'wx-item')
}

function referenceItem(ui, ref, index) {
  return button(`${glyph(ui, ref.icon)}<span><strong>${ref.title}</strong><small>${ref.location}</small></span>`, `data-ref="${index}"`, 'wx-item')
}

function showReference(ui, index) {
  const ref = references[index]
  if (ref) ui.dialog(ref.title, `<blockquote class="wx-quote">${ui.escape(ref.excerpt)}</blockquote><p class="wx-citation">${ui.escape(ref.location)}</p>`)
}

function timeline(ui) {
  return `<ol class="wx-timeline">${events.map((e, i) => `<li>${button(`<span class="wx-dot"></span><span><strong>${e.name}</strong><small>${e.tool} · ${e.span}</small></span>`, `data-route="workspace/tape/${i}"`, 'wx-event')}</li>`).join('')}</ol>`
}

export function mountInspector(host, ui, tab = 'files') {
  const selected = { activity: 'tools', context: 'files', references: 'sources' }[tab] || tab
  const start = ['files', 'sources', 'tools'].includes(selected) ? selected : 'files'
  const tabs = [['files', '上下文'], ['sources', '引用'], ['tools', '工具']]
  const paint = (active) => {
    const allFiles = section('会话文件', files.map(f => fileItem(ui, f)).join(''), files.length)
    const allRefs = section('引用片段', references.map((r, i) => referenceItem(ui, r, i)).join(''), references.length)
    const activity = section('本轮工具', timeline(ui), events.length)
    host.innerHTML = `<aside class="wx-inspector" aria-label="会话上下文">
      <header class="wx-inspector-head"><h2>${ui.icon('panel-right', 15)} 会话上下文</h2>${button(ui.icon('x', 15), 'data-dismiss aria-label="关闭上下文" title="关闭上下文"', 'wx-icon')}</header>
      <nav class="wx-tabs" aria-label="上下文分类">${tabs.map(([id, name]) => button(name, `data-tab="${id}" aria-pressed="${id === active}"`, 'wx-tab')).join('')}</nav>
      <div class="wx-inspector-body">${active === 'files' ? allFiles + allRefs + activity : active === 'tools' ? activity : allRefs}</div>
      <footer>${button(`${ui.icon('folder-open', 15)} 打开工作区 ${ui.icon('arrow-up-right', 14)}`, 'data-route="workspace"', 'wx-open-workspace')}</footer>
    </aside>`
  }
  const onClick = (e) => {
    const el = e.target.closest('button')
    if (!el) return
    if (el.hasAttribute('data-dismiss')) ui.closeInspector()
    else if (el.dataset.tab) { paint(el.dataset.tab); host.querySelector(`[data-tab="${el.dataset.tab}"]`)?.focus() }
    else if (el.dataset.route) ui.go(el.dataset.route)
    else if (el.hasAttribute('data-ref')) showReference(ui, Number(el.dataset.ref))
  }
  host.addEventListener('click', onClick)
  paint(start)
  return () => host.removeEventListener('click', onClick)
}

function codeRows(ui, lines, diff = false) {
  return `<div class="wx-lines" aria-label="${diff ? '差异内容' : '源代码'}" tabindex="0">${lines.map((text, i) => {
    const cls = diff ? (text.startsWith('+') ? 'wx-added' : text.startsWith('-') ? 'wx-removed' : '') : ''
    return `<div class="wx-code-line ${cls}"><i aria-hidden="true">${i + 1}</i><code>${ui.escape(text) || ' '}</code></div>`
  }).join('')}</div>`
}

function fileTree(ui, active) {
  return `<aside class="wx-tree" aria-label="工作区文件"><p>${ui.icon('folder-open', 14)} deepchat-ui</p>${files.map(f => `<details open><summary>${ui.icon('folder', 14)} ${f.path}</summary>${button(`${ui.icon(f.icon, 14)} ${f.name}`, `data-route="workspace/files/${f.name}" aria-current="${f === active}"`, 'wx-tree-file')}</details>`).join('')}</aside>`
}

function filePane(ui, file, view) {
  const isDoc = file.type === 'Markdown'
  const modes = isDoc ? [['preview', '预览'], ['code', '源码']] : [['code', '源码']]
  return `<div class="wx-file-layout">${fileTree(ui, file)}<article class="wx-viewer"><header class="wx-viewer-head"><span>${ui.icon(file.icon, 16)} ${file.path}/<b>${file.name}</b></span><div class="wx-mode">${modes.map(([id, label]) => button(label, `data-view="${id}" aria-pressed="${id === view}"`, 'wx-mode-button')).join('')}</div></header>${isDoc && view === 'preview' ? '<div class="wx-markdown"></div>' : codeRows(ui, file.lines)}<footer class="wx-file-meta">${file.type} <span>·</span> ${file.lines.length} 行 <span>·</span> UTF-8</footer></article></div>`
}

const diffs = [
  { file: files[0], lines: [' :root {', '-  --control-height: 36px;', '+  --control-height: 32px;', '+  --control-gap: 8px;', ' }'] },
  { file: files[1], lines: [' <form class="composer" @submit.prevent="send">', '+  <AttachmentShelf :files="attachments" />', '   <ChatEditor v-model="draft" />', '-  <SendButton />', '+  <SendButton :disabled="!draft.trim()" />', ' </form>'] }
]

function diffPane(ui, selected) {
  const item = diffs[selected]
  return `<div class="wx-file-layout"><aside class="wx-tree"><p>${ui.icon('git-branch', 15)} 设计评审</p><h3>未暂存的更改</h3>${diffs.map((d, i) => button(`${ui.icon(d.file.icon, 14)} ${d.file.name}<em>M</em>`, `data-diff="${i}" aria-current="${i === selected}"`, 'wx-tree-file')).join('')}</aside><article class="wx-viewer"><header class="wx-viewer-head"><span>${ui.icon('git-compare', 14)} ${item.file.path}/<b>${item.file.name}</b></span><small>工作副本</small></header>${codeRows(ui, item.lines, true)}</article></div>`
}

function terminalPane(ui, history) {
  return `<section class="wx-console"><header>${ui.icon('terminal', 17)} <b>模拟终端</b><small>deepchat-ui</small></header><div class="wx-output" role="log"><p>输入 help 查看可用命令。</p>${history.map(([command, output]) => `<div class="wx-prompt-history"><b>❯</b> ${ui.escape(command)}</div><pre>${ui.escape(output)}</pre>`).join('')}</div><form class="wx-command" data-shell><label for="wx-command-input">❯</label><input id="wx-command-input" placeholder="输入模拟命令" aria-label="终端命令" autocomplete="off" spellcheck="false" /></form></section>`
}

function terminalResponse(command) {
  const trim = command.trim()
  if (trim === 'help') return 'help          查看命令\npwd           当前工作目录\nls            列出文件\ncat <文件>    显示模拟文件\ngit status    查看变更\nclear         清空终端'
  if (trim === 'pwd') return '/workspace/deepchat-ui'
  if (trim === 'ls') return files.map(f => `${f.path}/${f.name}`).join('\n')
  if (trim === 'git status') return 'On branch design/review\n M styles/tokens.css\n M components/Composer.vue'
  if (trim.startsWith('cat ')) {
    const arg = trim.slice(4).trim()
    return files.find(f => arg === f.name || arg === `${f.path}/${f.name}`)?.lines.join('\n') || '未找到这个模拟文件。'
  }
  return '模拟终端不支持此命令。输入 help 查看可用命令。'
}

const previews = [
  { title: '输入框', url: 'deepchat.local/composer', text: '给助手发消息', kind: 'composer' },
  { title: '工具反馈', url: 'deepchat.local/tools', text: '已读取设计令牌', kind: 'tools' }
]

function browserPane(ui, current) {
  const entry = previews[current]
  return `<section class="wx-preview"><header>${button(ui.icon('arrow-left', 15), 'data-browser="0" aria-label="上一页"' + (current === 0 ? ' disabled' : ''), 'wx-icon')}${button(ui.icon('arrow-right', 15), 'data-browser="1" aria-label="下一页"' + (current === 1 ? ' disabled' : ''), 'wx-icon')}<div class="wx-address">${ui.icon('globe', 14)} ${entry.url}</div></header><article><div class="wx-browser-nav"><b>DeepChat</b><div>${previews.map((p, i) => button(p.title, `data-browser="${i}" aria-pressed="${i === current}"`, 'wx-mode-button')).join('')}</div></div><div class="wx-preview-content"><h2>${entry.title}</h2>${entry.kind === 'composer' ? `<form data-preview-send class="wx-preview-composer"><label for="wx-preview-input">消息</label><textarea required id="wx-preview-input" placeholder="${entry.text}"></textarea>${button('发送', 'data-preview-submit', 'wx-primary')}</form><output class="wx-preview-message"></output>` : `<div class="wx-browser-tools">${timeline(ui)}</div>`}</div></article></section>`
}

function agentPane(ui, stopped) {
  return `<section class="wx-sheet"><header>${glyph(ui, 'workflow')}<div><h2>子 Agent</h2><p>交互设计评审</p></div></header><div class="wx-agent-row"><div>${ui.icon('scan-eye', 17)}<span><strong>界面检查</strong><small>核对组件布局与焦点状态</small></span></div><span class="wx-status">${stopped ? '已取消' : '进行中'}</span></div><div class="wx-agent-actions">${button('查看记录', 'data-route="workspace/tape"', 'wx-outlined')}${button(stopped ? '重新运行' : '取消任务', 'data-agent', 'wx-outlined')}</div><div class="wx-agent-row"><div>${ui.icon('file-check', 17)}<span><strong>设计文档整理</strong><small>已整理输入区与工具反馈的观察记录</small></span></div><span class="wx-status">已完成</span></div>${button('打开 review.md', 'data-route="workspace/files/review.md"', 'wx-outlined')}</section>`
}

function auditPane(ui, trace, index) {
  const current = events[index]
  return `<div class="wx-audit"><div class="wx-audit-list"><h2>${trace ? '调用轨迹' : '运行时间线'}</h2><p>交互设计评审 · 14:32</p>${events.map((e, i) => button(`<span class="wx-audit-time">${e.time}</span><span><strong>${trace ? e.tool : e.name}</strong><small>${trace ? e.file : e.tool}</small></span>`, `data-event="${i}" aria-current="${i === index}"`, 'wx-audit-row')).join('')}</div><article><header>${ui.icon(current.icon, 16)}<h2>${current.name}</h2></header><dl>${[['工具', current.tool], ['目标', current.file], ['开始', current.time], ['耗时', current.span], ['结果', '已完成']].map(([key, val]) => `<div><dt>${key}</dt><dd>${val}</dd></div>`).join('')}</dl><p>${current.detail}</p>${trace ? `<pre>${ui.escape(JSON.stringify({ path: current.file, status: 'ok', duration: current.span }, null, 2))}</pre>` : ''}</article></div>`
}

function permissionPane(ui, choice) {
  return `<section class="wx-sheet"><header>${glyph(ui, 'shield-check')}<div><h2>工具审批</h2><p>交互设计评审</p></div></header><h3>写入评审记录</h3><p>设计助手请求保存本轮观察记录。</p><dl><div><dt>工具</dt><dd>write_file</dd></div><div><dt>目标文件</dt><dd>notes/review.md</dd></div></dl>${choice ? `<p role="status">${choice}</p>${button('重新预览请求', 'data-approval="reset"', 'wx-outlined')}` : `<div class="wx-agent-actions">${button('拒绝', 'data-approval="deny"', 'wx-outlined')}${button('允许本次操作', 'data-approval="allow"', 'wx-primary')}</div>`}</section>`
}

function mcpPane(ui, selected) {
  return `<section class="wx-preview"><header>${ui.icon('panels-top-left', 16)} <b>评审笔记</b><small>MCP 应用预览</small></header><article><div class="wx-browser-nav"><b>评审笔记</b><span>本地样例</span></div><div class="wx-preview-content"><h2>引用摘录</h2><div class="wx-mcp-nav">${references.map((r, i) => button(r.title, `data-mcp="${i}" aria-pressed="${i === selected}"`, 'wx-mode-button')).join('')}</div><blockquote class="wx-quote">${references[selected].excerpt}</blockquote><small>${references[selected].location}</small></div></article></section>`
}

// Keep local fixture actions when the reviewer moves between workspace tabs.
const session = {
  browser: 0,
  mcp: 0,
  stopped: false,
  approval: '',
  history: [['pwd', '/workspace/deepchat-ui']]
}

export function mountWorkspace(host, ui, route = 'workspace') {
  const [, rawArea, arg] = route.split('/')
  const area = areaLinks.some(([id]) => id === rawArea) ? rawArea : 'files'
  const file = files.find(f => f.name.toLowerCase() === arg?.toLowerCase()) || files[0]
  let view = file.type === 'Markdown' ? 'preview' : 'code'
  let diff = Math.max(0, diffs.findIndex(d => d.file.name === arg))
  let event = events[Number(arg)] ? Number(arg) : 0
  let markdown
  const paint = () => {
    markdown?.destroy()
    markdown = undefined
    const options = {
      files: () => filePane(ui, file, view),
      diff: () => diffPane(ui, diff),
      terminal: () => terminalPane(ui, session.history),
      browser: () => browserPane(ui, session.browser),
      mcp: () => mcpPane(ui, session.mcp),
      agents: () => agentPane(ui, session.stopped),
      tape: () => auditPane(ui, false, event),
      trace: () => auditPane(ui, true, event),
      approval: () => permissionPane(ui, session.approval)
    }
    host.innerHTML = `<section class="wx-workspace"><header class="wx-title"><span>${ui.icon('folder-open', 19)}</span><div><h1>工作区</h1><p>交互设计评审 / deepchat-ui</p></div></header><nav aria-label="工作区面板" class="wx-area-tabs">${areaLinks.map(([id, icon, label]) => button(`${ui.icon(icon, 15)} ${label}`, `data-route="workspace/${id}" aria-current="${id === area}"`, 'wx-tab')).join('')}</nav><div class="wx-area">${options[area]()}</div></section>`
    const preview = host.querySelector('.wx-markdown')
    if (preview) markdown = mountMarkdown(preview, file.lines.join('\n'))
  }
  const onClick = (e) => {
    const el = e.target.closest('button')
    if (!el || el.disabled) return
    const d = el.dataset
    if (d.route) return ui.go(d.route)
    if (d.view) view = d.view
    else if (d.diff !== undefined) diff = Number(d.diff)
    else if (d.event !== undefined) event = Number(d.event)
    else if (d.browser !== undefined) session.browser = Number(d.browser)
    else if (d.mcp !== undefined) session.mcp = Number(d.mcp)
    else if (d.agent !== undefined) session.stopped = !session.stopped
    else if (d.approval) session.approval = { reset: '', deny: '已拒绝写入。', allow: '已允许本次写入。' }[d.approval]
    else if (d.previewSubmit !== undefined) { el.closest('form').requestSubmit(); return }
    else return
    const attribute = Object.keys(d)[0]
    paint()
    const controls = host.querySelectorAll('.wx-area button:enabled')
    const target = Array.from(controls).find(b => b.dataset[attribute] === d[attribute]) ?? controls[0]
    target?.focus({ preventScroll: true })
  }
  const onSubmit = (e) => {
    e.preventDefault()
    if (e.target.hasAttribute('data-preview-send')) {
      const input = e.target.querySelector('textarea')
      const output = host.querySelector('.wx-preview-message')
      output.textContent = `已发送：${input.value}`
      input.value = ''
      return
    }
    if (!e.target.hasAttribute('data-shell')) return
    const cmd = e.target.querySelector('input').value.trim()
    if (!cmd) return
    session.history = cmd === 'clear' ? [] : [...session.history, [cmd, terminalResponse(cmd)]]
    paint()
    host.querySelector('[data-shell] input')?.focus()
    const log = host.querySelector('.wx-output')
    log.scrollTop = log.scrollHeight
  }
  host.addEventListener('click', onClick)
  host.addEventListener('submit', onSubmit)
  paint()
  return () => {
    markdown?.destroy()
    host.removeEventListener('click', onClick)
    host.removeEventListener('submit', onSubmit)
  }
}

import './screens.css'
import logo from '../../../../src/renderer/src/assets/splash/logo-v3-light.svg?inline'

const groups = [
  ['工作台', [['overview', '用量概览'], ['appearance', '外观'], ['general', '通用'], ['environments', '目录环境']]],
  ['模型与工具', [['providers', '模型供应商'], ['agents', 'DeepChat Agent'], ['acp', 'ACP Agent'], ['mcp', 'MCP 服务'], ['ocr', '文字识别'], ['toolchains', '工具链'], ['plugins', '插件']]],
  ['知识与自动化', [['knowledge', '知识库'], ['memory', '记忆'], ['prompts', '提示词'], ['cron', '定时任务'], ['remote', '远程连接']]],
  ['应用', [['notifications', '通知与 Hooks'], ['data', '数据与隐私'], ['shortcuts', '快捷键'], ['debug', '调试'], ['about', '关于']]]
]
const settings = Object.fromEntries(groups.flatMap(([, entries]) => entries))
const windows = [ ['floating', '悬浮球'], ['splash', '启动窗口'], ['browser', '浏览器活动层'], ['pip', '浏览器画中画'], ['cua-pip', '桌面画中画'], ['cua', 'Computer Use 设置'], ['feishu', '飞书设置'] ]
const plugins = [
  ['cua', 'Computer Use', 'monitor', '借助屏幕和光标与桌面应用交互。', '插件'],
  ['feishu', '飞书 / Lark', 'send', '将会话连接到消息、文档与多维表格。', '插件'],
  ['nowledge', 'Nowledge Mem', 'brain', '检索相关记忆，延续之前的工作。', '插件'],
  ['memcode', 'MemCode', 'code', '在开发会话中检索代码记忆。', '插件'],
  ['writing', '文档整理', 'file-text', '把会议笔记整理成结构化文档。', 'Skills'],
  ['review', '代码审阅', 'git-branch', '检查改动，整理审阅意见。', 'Skills'],
  ['files', 'Filesystem', 'folder', '访问当前示例工作区中的文件。', 'MCP'],
  ['docs', 'Documentation', 'book-open', '检索参考资料，查看文档片段。', 'MCP']
]
const catalogTabs = { all: '插件', skills: 'Skills', mcp: 'MCP' }
const providerModels = { OpenAI: ['GPT-4.1', 'GPT-4.1 mini'], Anthropic: ['Claude Sonnet', 'Claude Haiku'], Ollama: ['Qwen3', 'Gemma 3'] }
const state = {
  prefs: {}, provider: 'OpenAI', catalog: '插件', installed: new Set(['cua', 'nowledge', 'writing', 'files']),
  queries: {}, window: 'floating', expanded: true, paused: false, granted: false, loggedIn: false,
  providerState: { OpenAI: '就绪', Anthropic: '待配置', Ollama: '就绪' },
  prompts: [{ name: '代码审阅', body: '检查这次改动的行为、可读性与回归风险。' }, { name: '会议纪要', body: '按决定、行动项和负责人整理会议内容。' }],
  jobs: [{ name: '每周项目摘要', body: '汇总工作区一周内的改动。', period: '每周五 17:00' }],
  notes: [{ name: '回复偏好', body: '优先使用简体中文和紧凑的技术说明。' }],
  agents: [{ name: 'DeepChat', body: '工作区通用助手' }, { name: '研究助手', body: '搜索资料并整理出处' }],
  services: [{ name: 'Filesystem', body: '本地文件工具 · stdio' }, { name: 'Documentation', body: '参考文档 · HTTP' }],
  hooks: [{ name: '会话完成', body: '将完成事件写入工作区摘要。' }],
  shortcuts: { '新建对话': '⌘ N', '搜索会话': '⌘ K', '打开设置': '⌘ ,' }
}

export function mountScreen(host, ui, route) {
  const root = document.createElement('div')
  root.className = 'dc-scenes'
  host.replaceChildren(root)
  const [screen, destination, detail] = route.split('/')
  const section = Object.hasOwn(settings, destination) ? destination : 'appearance'
  if (screen === 'settings' && section === 'providers' && Object.hasOwn(providerModels, detail)) state.provider = detail
  if (screen === 'windows') state.window = windows.some(([id]) => id === destination) ? destination : 'floating'
  if (screen === 'plugins') state.catalog = Object.hasOwn(catalogTabs, destination) ? catalogTabs[destination] : '插件'
  const { icon, escape: esc } = ui
  const attr = (value) => esc(String(value)).replaceAll('"', '&quot;').replaceAll("'", '&#39;')
  const saved = (key, fallback) => state.prefs[key] ?? fallback
  const go = (label, to) => `<button type="button" class="ds-link" data-go="${attr(to)}">${esc(label)} ${icon('arrow-right', 14)}</button>`
  const action = (label, id, primary = false, symbol = '') => `<button type="button" class="ds-btn${primary ? ' ds-primary' : ''}" data-act="${attr(id)}">${symbol ? icon(symbol, 15) : ''}${esc(label)}</button>`
  const badge = (label, type = '') => `<span class="ds-status ${type ? `ds-${type}` : ''}">${type ? '<i></i>' : ''}${esc(label)}</span>`
  const group = (title, body) => `<section class="ds-group"><h3>${esc(title)}</h3><div class="ds-rows">${body}</div></section>`
  const row = (label, hint, control) => `<div class="ds-row"><div><strong>${esc(label)}</strong>${hint ? `<small>${esc(hint)}</small>` : ''}</div><div class="ds-control">${control}</div></div>`
  const toggle = (label, key, initial = false) => `<label class="ds-switch"><input type="checkbox" role="switch" aria-label="${attr(label)}" data-pref="${key}" ${saved(key, initial) ? 'checked' : ''}><span></span></label>`
  const select = (label, key, options) => `<select class="ds-select" aria-label="${attr(label)}" data-pref="${key}">${options.map(opt => `<option ${saved(key, options[0]) === opt ? 'selected' : ''}>${esc(opt)}</option>`).join('')}</select>`
  const heading = (title, description = '', right = '') => `<header class="ds-heading"><div><h2>${esc(title)}</h2>${description ? `<p>${esc(description)}</p>` : ''}</div>${right}</header>`
  const mini = (mode) => `<span class="ds-mini ds-${mode}" aria-hidden="true"><i></i><b><em></em><em></em><u></u></b></span>`
  const search = (key, label) => `<label class="ds-search">${icon('search', 15)}<input type="search" aria-label="${attr(label)}" placeholder="${attr(label)}" data-filter="${key}" value="${attr(state.queries[key] || '')}"></label>`
  const listSections = {
    prompts: ['prompts', '系统提示词', '新建提示词'], cron: ['jobs', '计划中的任务', '新建任务'],
    memory: ['notes', '工作区记忆', '添加记忆'], agents: ['agents', '可用 Agent', '创建 Agent'],
    mcp: ['services', '服务列表', '添加服务'], notifications: ['hooks', '通知 Hooks', '新建 Hook']
  }

  function appearance() {
    const modes = [['light', '浅色'], ['dark', '深色'], ['system', '跟随系统']]
    const previews = modes.map(([mode, label]) => `<button type="button" class="ds-swatch" data-mode="${mode}" aria-pressed="${ui.getTheme() === mode}"><span class="ds-swatch-preview">${mode === 'system' ? mini('day') + mini('night') : mini(mode === 'light' ? 'day' : 'night')}</span><span>${label}<b>${ui.getTheme() === mode ? icon('check', 13) : ''}</b></span></button>`).join('')
    return heading('外观', '选择工作区的显示方式。') + group('主题模式', `<div class="ds-swatches">${previews}</div>`) + group('显示', [
      row('界面语言', '当前原型的界面文案为简体中文。', select('界面语言', 'language', ['简体中文', 'English', '日本語'])),
      row('内容字号', '预览下方消息正文的阅读大小。', select('内容字号', 'typeSize', ['标准', '紧凑', '大字'])),
      `<div class="ds-type-preview ds-type-${['紧凑', '标准', '大字'].indexOf(saved('typeSize', '标准'))}"><small>正文预览</small><p>工作区已就绪。你可以开始一段新对话。</p></div>`
    ].join(''))
  }

  function overview() {
    const week = saved('range', '最近 7 天') === '最近 7 天'
    const bars = week ? [32, 57, 41, 75, 54, 88, 70] : [28, 48, 42, 59, 67, 51, 86, 77, 94, 80, 68, 89]
    return heading('用量概览', '查看工作区的模型调用与使用趋势。', select('统计周期', 'range', ['最近 7 天', '最近 30 天'])) + `<div class="ds-metrics">${[['总 Token', week ? '124,860' : '512,400'], ['模型调用', week ? '182' : '768'], ['活跃会话', week ? '24' : '68']].map(([name, n]) => `<div><small>${name}</small><strong>${n}</strong></div>`).join('')}</div>` + group('Token 用量趋势', `<figure class="ds-chart"><div role="img" aria-label="${week ? '本周' : '本月'}的 Token 用量柱状图">${bars.map(n => `<i style="--bar:${n}%"></i>`).join('')}</div><figcaption><span>${week ? '周一' : '月初'}</span><span>${week ? '周日' : '月末'}</span></figcaption></figure>`) + group('模型分布', row('GPT-4.1', 'OpenAI', '58%') + row('Claude Sonnet', 'Anthropic', '29%') + row('Qwen3', 'Ollama', '13%'))
  }

  function providers() {
    const p = state.provider
    return heading('模型供应商', '配置连接，选择可在会话中调用的模型。') + `<div class="ds-segments" aria-label="选择供应商">${Object.keys(providerModels).map(name => `<button type="button" data-provider="${name}" aria-pressed="${name === p}">${name}</button>`).join('')}</div>` + group(`${p} 连接`, [
      row('服务状态', '连接检查使用本地示例结果。', badge(state.providerState[p], state.providerState[p] === '就绪' ? 'ok' : 'warn')),
      row('接口类型', p === 'Ollama' ? '本地模型服务' : '兼容的模型 API', `<code>${p === 'Ollama' ? 'localhost:11434' : p + ' API'}</code>`),
      row('连接验证', '可切换到成功或失败状态检查反馈。', action('检查连接', 'check-provider') + action('模拟失败', 'fail-provider')),
      state.providerState[p] === '连接失败' ? '<p class="ds-error" role="alert">示例服务未响应，请检查配置并重试。</p>' : ''
    ].join('')) + group('模型列表', providerModels[p].map((model, i) => row(model, p, toggle(`启用 ${model}`, `model-${p}-${i}`, !i))).join(''))
  }

  function records() {
    const [key, title, add] = listSections[section]
    const entries = state[key].map((item, i) => row(item.name, item.period ? `${item.period} · ${item.body}` : item.body, ['agents', 'services', 'jobs', 'hooks'].includes(key) ? toggle(`启用 ${item.name}`, `${key}-on-${i}`, true) + action('编辑', `edit:${key}:${i}`) : action('编辑', `edit:${key}:${i}`))).join('')
    const extras = {
      memory: row('启用记忆', '在后续会话中使用保存的偏好。', toggle('启用记忆', 'remember', true)),
      cron: row('调度器', '所有任务使用本地时区。', badge('运行中', 'ok')),
      notifications: row('桌面通知', '预览任务完成后的通知。', action('发送示例', 'notify')),
      mcp: row('默认授权', '工具首次调用时的确认方式。', select('默认授权', 'mcp-permission', ['询问', '仅允许只读工具']))
    }
    return heading(settings[section], '', action(add, `edit:${key}:new`, true, 'plus')) + group(title, entries || '<p class="ds-empty">还没有记录。</p>') + (extras[section] ? group('行为', extras[section]) : '')
  }

  function specificSettings() {
    if (section === 'appearance') return appearance()
    if (section === 'overview') return overview()
    if (section === 'providers') return providers()
    if (listSections[section]) return records()
    if (section === 'plugins') return heading('插件') + group('已启用的扩展', plugins.filter(([id]) => state.installed.has(id)).map(([, name, , hint]) => row(name, hint, badge('已启用', 'ok'))).join('')) + go('打开插件中心', 'plugins')
    const sections = {
      general: [['会话', [row('自动跟随新消息', '生成回复时滚动到新内容。', toggle('自动跟随新消息', 'follow', true)), row('复制时包含思考过程', '', toggle('复制时包含思考过程', 'copy-reasoning'))]], ['启动与系统', [row('登录时启动 DeepChat', '', toggle('登录时启动', 'login')), row('默认命令行', '', select('默认命令行', 'shell', ['系统默认', 'zsh', 'bash']))]]],
      environments: [['目录列表', [row('deepchat', '/workspace/deepchat', badge(saved('archive', false) ? '已归档' : '使用中') + action(saved('archive', false) ? '恢复' : '归档', 'archive')), row('design-notes', '/workspace/design-notes', badge('可用', 'ok'))]]],
      acp: [['Agent 注册表', [row('Claude Code', '通过 ACP 在独立进程中运行。', toggle('启用 Claude Code', 'acp-claude', true)), row('Codex CLI', '本地命令行 Agent', toggle('启用 Codex CLI', 'acp-codex'))]], ['工具共享', [row('共享 MCP 服务', '允许 ACP Agent 使用已配置的服务。', toggle('共享 MCP 服务', 'acp-mcp', true))]]],
      ocr: [['文档识别', [row('自动提取文本', '将图片和扫描文档转为可搜索的内容。', toggle('自动提取文本', 'ocr', true)), row('识别引擎', 'Light OCR', badge('可用', 'ok')), row('测试识别', '使用内置发票图片样例。', action('识别样例', 'ocr-test'))]]],
      toolchains: [['本地运行时', ['Node.js', 'Python'].map((name, i) => row(name, i ? 'Python 3.12' : 'Node 24', select(`${name} 来源`, `runtime-${i}`, ['系统安装', 'DeepChat 托管']))) ]],
      knowledge: [['检索服务', ['RAGFlow', 'Dify', 'FastGPT'].map((name, i) => row(name, '用于消息引用和资料检索', toggle(`使用 ${name}`, `kb-${i}`, !i)))], ['知识文档', [row('设计规范.md', '工作区资料 · Markdown', badge('已索引', 'ok')), row('接入指南.pdf', '工作区资料 · PDF', badge('已索引', 'ok'))]]],
      remote: [['Telegram', [row('远程会话', '通过绑定的聊天发送消息。', toggle('远程会话', 'telegram')), row('配对状态', '', badge(saved('paired', false) ? '已配对' : '待配对', saved('paired', false) ? 'ok' : 'warn') + action(saved('paired', false) ? '取消配对' : '模拟配对', 'pair'))]]],
      data: [['备份与同步', [row('自动备份', '将会话快照保存在工作区目录。', toggle('自动备份', 'backup', true)), row('最近备份', saved('backed-up', false) ? '刚刚 · 模拟快照' : '今天 09:24 · 18.6 MB', action('创建备份', 'backup'))]], ['隐私', [row('清除示例缓存', saved('cleared', false) ? '0 KB' : '4.2 MB', action('清除缓存', 'clear'))]]],
      shortcuts: [['应用快捷键', Object.entries(state.shortcuts).map(([label, keys], i) => row(label, '', `<kbd>${esc(keys)}</kbd>` + action('编辑', `shortcut:${i}`)))]],
      debug: [['诊断', [row('记录追踪事件', '查看会话中工具调用的详细时间线。', toggle('记录追踪事件', 'trace')), row('首次启动引导', '', go('打开引导', 'welcome')), row('启动窗口', '', action('预览', 'open-splash'))]]],
      about: [['DeepChat', [row('版本', '桌面应用', '<code>1.1.5 beta</code>'), row('更新通道', '', select('更新通道', 'updates', ['稳定版', '测试版'])), row('最近更新检查', saved('update', false) ? '刚刚 · 当前已是最新版本' : '尚未检查', action('检查更新', 'update'))]]]
    }
    return heading(settings[section]) + sections[section].map(([name, items]) => group(name, items.join(''))).join('')
  }

  function settingsView() {
    const nav = groups.map(([name, entries]) => `<div class="ds-nav-group"><h3>${name}</h3>${entries.map(([key, label]) => `<button type="button" data-match="nav" data-go="settings/${key}" ${section === key ? 'aria-current="page"' : ''}>${label}</button>`).join('')}</div>`).join('')
    return `<div class="ds-settings"><nav class="ds-settings-nav" aria-label="设置导航">${search('nav', '筛选设置')}${nav}<p data-no-match="nav" hidden>没有匹配的设置</p></nav><div class="ds-scroll"><div class="ds-content">${specificSettings()}</div></div></div>`
  }

  function pluginView() {
    const cards = plugins.filter(p => p[4] === state.catalog).map(([id, name, glyph, hint]) => `<article class="ds-plugin" data-match="catalog"><div class="ds-plugin-top"><span class="ds-glyph">${icon(glyph, 22)}</span>${state.installed.has(id) ? badge('已启用', 'ok') : ''}</div><h3>${esc(name)}</h3><p>${esc(hint)}</p><div>${action(state.installed.has(id) ? '停用' : '启用', `install:${id}`)}${['cua', 'feishu'].includes(id) ? action('设置', `window:${id}`) : ''}</div></article>`).join('')
    return `<div class="ds-page">${heading('插件中心', '管理工作区可使用的扩展、技能和工具。')}<div class="ds-catalog-tools"><div class="ds-segments">${['插件', 'Skills', 'MCP'].map(key => `<button type="button" aria-pressed="${state.catalog === key}" data-catalog="${key}">${key}</button>`).join('')}</div>${search('catalog', '搜索当前分类')}</div><div class="ds-grid">${cards}</div><p class="ds-empty" data-no-match="catalog" hidden>没有找到匹配的扩展。</p></div>`
  }

  function welcome() {
    return `<div class="ds-welcome"><div class="ds-welcome-body"><img class="ds-brandmark" width="58" height="58" src="${logo}" alt=""><h2>欢迎使用 DeepChat</h2><p>连接一个模型，开始你的第一段对话。</p>${group('工作区配置', row('模型连接', state.loggedIn ? '示例账号已连接' : '使用 ChatGPT 或已有的模型供应商。', state.loggedIn ? badge('已完成', 'ok') : action('模拟登录', 'login')) + row('模型供应商', '选择用于聊天的模型。', go('配置', 'settings/providers')) + row('工具与扩展', '选择 Agent 可以调用的工具。', go('浏览插件', 'plugins')))}<div class="ds-welcome-end">${action('进入会话', 'enter-chat', true, 'arrow-right')}</div></div></div>`
  }

  function windowContent() {
    switch (state.window) {
      case 'floating': return `<div class="ds-float">${state.expanded ? `<div class="ds-float-menu"><h3>最近会话</h3>${row('交互设计评审', '正在生成', '<span class="ds-dot"></span>')}${row('发布说明', '等待输入', go('继续', 'chat'))}</div>` : ''}${action(state.expanded ? '收起会话' : '展开会话', 'expand', true, 'message-square')}</div>`
      case 'splash': return `<div class="ds-splash"><img width="43" height="43" src="${logo}" alt=""><h3>DeepChat</h3><progress value="${saved('loaded', false) ? '100' : '68'}" max="100" aria-label="启动进度"></progress><p>${saved('loaded', false) ? '工作区已就绪' : '正在载入工作区…'}</p>${action(saved('loaded', false) ? '重新预览' : '完成启动', 'load')}</div>`
      case 'browser': case 'pip': case 'cua-pip': return `<div class="ds-native"><div class="ds-placeholder-browser"><div>${icon(state.window === 'cua-pip' ? 'monitor' : 'globe', 15)}<code>${state.window === 'cua-pip' ? '桌面 · 工作区' : 'docs.example.test / guide'}</code></div><h3>${state.window === 'cua-pip' ? '设计工作区' : '项目接入指南'}</h3><b></b><i></i><i></i></div><div class="ds-pip-bar">${badge(state.paused ? '已暂停' : '进行中', state.paused ? 'warn' : 'ok')}<span>${state.window === 'browser' ? '网页活动指示器' : 'Agent 会话'}</span>${action(state.paused ? '继续' : '暂停', 'pause')}</div></div>`
      case 'cua': return `<div class="ds-plugin-window">${heading('Computer Use')}${group('系统权限', row('辅助功能', '控制鼠标和键盘。', badge('已允许', 'ok')) + row('屏幕录制', '读取当前桌面视图。', badge(state.granted ? '已允许' : '待授权', state.granted ? 'ok' : 'warn')))}${action(state.granted ? '重置授权样例' : '模拟授权', 'grant', true)}</div>`
      case 'feishu': return `<div class="ds-plugin-window">${heading('飞书 / Lark')}${group('连接配置', row('平台', '', select('平台', 'feishu-brand', ['飞书', 'Lark'])) + row('应用凭据', '使用内置的示例凭据。', badge('演示账号')) + row('工具预设', '', select('工具预设', 'feishu-preset', ['默认', '消息', '文档', '日历'])))}${action('保存设置', 'feishu-save', true)}</div>`
    }
  }

  function windowsView() {
    return `<div class="ds-page">${heading('附属窗口', '选择一个窗口，预览它在桌面上的独立状态。', `<select class="ds-select" aria-label="选择窗口" data-window>${windows.map(([key, name]) => `<option value="${key}" ${state.window === key ? 'selected' : ''}>${name}</option>`).join('')}</select>`)}<div class="ds-desktop"><article class="ds-device"><header>${icon('panels-top-left', 14)}${esc(windows.find(([key]) => key === state.window)[1])}</header><div class="ds-device-body">${windowContent()}</div></article></div></div>`
  }

  function applyFilter(key) {
    const term = (state.queries[key] || '').trim().toLowerCase()
    const items = [...root.querySelectorAll(`[data-match="${key}"]`)]
    for (const item of items) item.hidden = !item.textContent.toLowerCase().includes(term)
    root.querySelector(`[data-no-match="${key}"]`)?.toggleAttribute('hidden', items.some(item => !item.hidden))
    for (const grp of root.querySelectorAll('.ds-nav-group')) grp.hidden = !grp.querySelector('button:not([hidden])')
  }

  function render() {
    const scroll = root.querySelector('.ds-scroll')?.scrollTop || 0
    const previousNav = root.querySelector('.ds-settings-nav')
    const navScroll = previousNav?.scrollTop || 0
    const navOffset = previousNav?.scrollLeft || 0
    root.innerHTML = screen === 'settings' ? settingsView() : screen === 'plugins' ? pluginView() : screen === 'windows' ? windowsView() : welcome()
    if (screen === 'settings') {
      applyFilter('nav')
      root.querySelector('.ds-scroll').scrollTop = scroll
      const nav = root.querySelector('.ds-settings-nav')
      nav.scrollTop = navScroll
      nav.scrollLeft = navOffset
      const active = nav.querySelector('[aria-current]')
      if (active && !previousNav) {
        if (active.offsetTop > nav.clientHeight) nav.scrollTop = active.offsetTop - nav.clientHeight / 2
        if (active.offsetLeft + active.offsetWidth > nav.clientWidth) nav.scrollLeft = active.offsetLeft - 15
      }
    }
    if (screen === 'plugins') applyFilter('catalog')
  }

  function formDialog(title, fields, submitLabel, save, variant = '') {
    const previous = document.activeElement
    const dialog = document.createElement('dialog')
    dialog.className = `ds-dialog ${variant}`
    dialog.setAttribute('aria-label', title)
    dialog.innerHTML = `<form><header><h3>${esc(title)}</h3><button type="button" class="ds-close" aria-label="关闭">${icon('x', 16)}</button></header><div class="ds-fields">${fields}</div><footer><button type="button" class="ds-btn" data-cancel>取消</button><button class="ds-btn ${variant === 'ds-destructive' ? 'ds-danger' : 'ds-primary'}" type="submit">${esc(submitLabel)}</button></footer></form>`
    root.append(dialog)
    const close = () => dialog.close()
    dialog.querySelector('.ds-close').onclick = close
    dialog.querySelector('[data-cancel]').onclick = close
    dialog.onclose = () => { dialog.remove(); if (previous?.isConnected) previous.focus() }
    dialog.querySelector('form').onsubmit = (e) => {
      e.preventDefault()
      save(new FormData(e.currentTarget))
      close()
      render()
      if (previous?.dataset.act) root.querySelector(`[data-act="${CSS.escape(previous.dataset.act)}"]`)?.focus()
    }
    dialog.showModal()
  }

  function editRecord(key, index) {
    const item = state[key][index] || { name: '', body: '', period: '每天 09:00' }
    const field = (name, label, value) => `<label>${label}<input name="${name}" value="${attr(value)}" required pattern=".*[^\\s].*" maxlength="100"></label>`
    formDialog(index === 'new' ? listSections[section][2] : `编辑${settings[section]}`, field('name', '名称', item.name) + (key === 'jobs' ? field('period', '执行时间', item.period) : '') + `<label>内容<textarea name="body" rows="4" required maxlength="2400">${esc(item.body)}</textarea></label>`, '保存', data => {
      const result = { name: data.get('name').trim(), body: data.get('body').trim() }
      if (key === 'jobs') result.period = data.get('period').trim()
      if (index === 'new') state[key].push(result)
      else state[key][index] = result
      ui.toast('示例已保存')
    }, key === 'prompts' ? 'ds-sheet' : '')
  }

  root.addEventListener('input', ({ target }) => {
    if (target.dataset.filter) { state.queries[target.dataset.filter] = target.value; applyFilter(target.dataset.filter) }
  })
  root.addEventListener('change', ({ target }) => {
    if (target.hasAttribute('data-window')) { ui.go(`windows/${target.value}`); return }
    if (!target.dataset.pref) return
    state.prefs[target.dataset.pref] = target.type === 'checkbox' ? target.checked : target.value
    if (['range', 'typeSize'].includes(target.dataset.pref)) { render(); root.querySelector(`[data-pref="${target.dataset.pref}"]`).focus() }
  })
  root.addEventListener('click', event => {
    const el = event.target.closest('button')
    if (!el) return
    const { go: dest, mode, provider, catalog, act } = el.dataset
    if (dest) { ui.go(dest); return }
    if (mode) { ui.setTheme(mode); if (root.isConnected) { render(); root.querySelector(`[data-mode="${mode}"]`).focus() } return }
    if (provider) { ui.go(`settings/providers/${provider}`); return }
    if (catalog) { const tab = Object.keys(catalogTabs).find(key => catalogTabs[key] === catalog); ui.go(`plugins/${tab}`); return }
    if (!act) return
    const [verb, key, idx] = act.split(':')
    if (verb === 'edit') { editRecord(key, idx); return }
    if (verb === 'shortcut') {
      const label = Object.keys(state.shortcuts)[+key]
      formDialog(`编辑快捷键 · ${label}`, `<label>按键组合<input name="keys" value="${attr(state.shortcuts[label])}" required maxlength="24"></label>`, '保存', data => { state.shortcuts[label] = data.get('keys'); ui.toast('快捷键已更新') }); return
    }
    if (verb === 'clear') { formDialog('清除示例缓存？', '<p>清除预览中的 4.2 MB 缓存。会话记录会继续保留。</p>', '确认清除', () => { state.prefs.cleared = true; ui.toast('示例缓存已清除') }, 'ds-destructive'); return }
    if (verb === 'window' || verb === 'open-splash') { ui.go(`windows/${key || 'splash'}`); return }
    if (verb === 'enter-chat') { ui.go('chat'); return }
    if (verb === 'ocr-test') { ui.dialog('文本识别结果', '<p>项目：设计评审<br>日期：11 月 24 日<br>金额：¥128.00</p>'); return }
    if (verb === 'notify') { ui.toast('会话已完成 · 交互设计评审'); return }
    if (verb === 'feishu-save') { ui.toast('飞书示例设置已保存'); return }
    switch (verb) {
      case 'install': if (state.installed.has(key)) state.installed.delete(key); else state.installed.add(key); break
      case 'check-provider': state.providerState[state.provider] = '就绪'; ui.toast('模拟连接成功'); break
      case 'fail-provider': state.providerState[state.provider] = '连接失败'; break
      case 'archive': state.prefs.archive = !state.prefs.archive; break
      case 'pair': state.prefs.paired = !state.prefs.paired; break
      case 'backup': state.prefs['backed-up'] = true; ui.toast('示例快照已创建'); break
      case 'update': state.prefs.update = true; break
      case 'login': state.loggedIn = true; ui.toast('示例账号已连接'); break
      case 'expand': state.expanded = !state.expanded; break
      case 'load': state.prefs.loaded = !state.prefs.loaded; break
      case 'grant': state.granted = !state.granted; break
      case 'pause': state.paused = !state.paused; break
      default: return
    }
    render()
    root.querySelector(`[data-act="${CSS.escape(act)}"]`)?.focus()
  })
  render()
  if (screen === 'settings' && section === 'appearance') {
    const observer = new MutationObserver(() => {
      for (const button of root.querySelectorAll('[data-mode]')) {
        const selected = ui.getTheme() === button.dataset.mode
        button.setAttribute('aria-pressed', String(selected))
        button.querySelector('span:last-child > b').innerHTML = selected ? icon('check', 13) : ''
      }
    })
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] })
    return () => observer.disconnect()
  }
}

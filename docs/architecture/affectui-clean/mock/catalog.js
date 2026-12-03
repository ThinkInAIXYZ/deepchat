import './catalog.css'

const families = [
  [
    '操作与快捷键',
    [
      ['button', '按钮'],
      ['button-group', '按钮组'],
      ['toggle', '切换按钮'],
      ['kbd', '快捷键'],
      ['dc-ui/button', '操作与复制按钮', 'DcButton DcCopyButton'],
      ['dc-ui/form-actions', '表单操作区', 'DcFormActions']
    ]
  ],
  [
    '表单与选择',
    [
      ['input', '输入框'],
      ['input-group', '组合输入框'],
      ['textarea', '多行输入'],
      ['label', '字段标签'],
      ['field', '字段组'],
      ['form', '表单'],
      ['checkbox', '复选框'],
      ['radio-group', '单选组'],
      ['switch', '开关'],
      ['select', '选择器'],
      ['combobox', '可搜索选择器'],
      ['slider', '滑块'],
      ['calendar', '日期选择'],
      ['dc-ui/form', '校验与提交', 'DcForm DcFormField DcSubmitButton'],
      ['dc-ui/choice-group', '选项组', 'DcCheckboxGroup DcRadioGroup'],
      ['dc-ui/toggle-row', '开关设置行', 'DcToggleRow']
    ]
  ],
  [
    '浮层与菜单',
    [
      ['dialog', '对话框'],
      ['alert-dialog', '确认对话框'],
      ['sheet', '侧面板'],
      ['dropdown-menu', '下拉菜单'],
      ['context-menu', '上下文菜单'],
      ['popover', '锚定浮层'],
      ['tooltip', '工具提示'],
      ['hover-card', '悬停卡片'],
      ['menubar', '菜单栏'],
      ['dc-ui/confirm-dialog', '操作确认', 'DcConfirmDialog'],
      ['dc-ui/dropdown-action-item', '菜单操作项', 'DcDropdownActionItem'],
      ['dc-ui/popover', '设置浮层', 'DcPopover'],
      ['dc-ui/sheet-panel', '表单侧栏', 'DcSheetPanel'],
      ['dc-ui/tooltip', '快捷键提示', 'DcTooltip']
    ]
  ],
  [
    '内容与反馈',
    [
      ['badge', '徽标'],
      ['alert', '消息提示'],
      ['empty', '空状态'],
      ['skeleton', '骨架占位'],
      ['spinner', '加载指示'],
      ['progress', '进度条'],
      ['card', '内容卡片'],
      ['aspect-ratio', '固定比例预览'],
      ['avatar', '头像'],
      ['chart', '用量图表'],
      ['table', '数据表格'],
      ['item', '列表项'],
      ['dc-ui/badge', '能力徽标', 'DcBadge'],
      ['dc-ui/status-pill', '状态标记', 'DcStatusPill'],
      ['dc-ui/empty', '操作空态', 'DcEmpty'],
      ['dc-ui/skeleton', '列表占位', 'DcSkeleton'],
      ['dc-ui/inline-error', '行内错误', 'DcInlineError'],
      ['dc-ui/toast', '桌面通知', 'DcToast ManagedNotificationToast']
    ]
  ],
  [
    '结构与导航',
    [
      ['separator', '分隔线'],
      ['tabs', '标签页'],
      ['accordion', '手风琴'],
      ['collapsible', '折叠区'],
      ['scroll-area', '滚动区'],
      ['breadcrumb', '面包屑'],
      ['navigation-menu', '导航菜单'],
      ['sidebar', '侧边导航'],
      ['dc-ui/section-card', '设置分组', 'DcSectionCard']
    ]
  ]
]

const controls = families.flatMap(([group, members]) =>
  members.map(([key, title, alias = '']) => {
    const id = key.includes('/') ? key : `shadcn/${key}`
    return { key, id, group, title, alias, anchor: id.replace('/', '-') }
  })
)

const modelNames = ['Claude Sonnet', 'GPT-4.1', 'Gemini Flash', '本地模型']

function modelForm(id, button = '保存') {
  return `<form class="cc-stack" data-save><label for="${id}">模型别名</label><input id="${id}" name="alias" placeholder="例如 研究助手" required maxlength="36"><button class="cc-btn cc-primary" type="submit">${button}</button></form>`
}

function check(label, checked = '', type = 'checkbox', name = '') {
  return `<label class="cc-check"><input type="${type}" ${name ? `name="${name}"` : ''} ${checked}>${label}</label>`
}

function listMenu(name, items, extra = '') {
  return `<details class="cc-menu" ${extra}><summary>${name}</summary><div class="cc-menu-content">${items.map(([label, shortcut = '']) => `<button type="button" data-note="已选择${label}">${label}${shortcut ? `<kbd>${shortcut}</kbd>` : ''}</button>`).join('')}</div></details>`
}

function switchRow(label, description, checked = true) {
  return `<label class="cc-switch-row"><span><strong>${label}</strong>${description ? `<small>${description}</small>` : ''}</span><input type="checkbox" role="switch" ${checked ? 'checked' : ''}></label>`
}

function example({ key, anchor }, ui) {
  const id = `cc-${anchor}`
  const icon = (name, size) => ui.icon(name, size || 15)
  const btn = (label, action, style = '', glyph = '') =>
    `<button type="button" class="cc-btn ${style}" ${action}>${glyph ? icon(glyph) : ''}${label}</button>`
  const open = (label, kind, glyph = '') => btn(label, `data-modal="${kind}"`, '', glyph)
  const badge = (text, modifier = '') => `<span class="cc-badge ${modifier}">${text}</span>`
  const note = (label, text, style) => btn(label, `data-note="${text}"`, style)
  const copyButton = btn('复制', 'data-copy', '', 'copy')
  const loader = '<span class="cc-spinner" aria-hidden="true"></span>'
  switch (key) {
    case 'button':
      return `<div class="cc-row">${note('发送', '模拟消息已发送', 'cc-primary')}${note('取消', '已取消')}${btn('保存', 'disabled')}</div>`
    case 'button-group':
      return `<div class="cc-segment" aria-label="文件显示" data-segment>${['列表', '紧凑', '网格'].map((value, i) => `<button type="button" aria-pressed="${i === 0}">${value}</button>`).join('')}</div>`
    case 'toggle':
      return btn('收藏会话', 'aria-pressed="false" data-toggle', '', 'star')
    case 'kbd':
      return '<div class="cc-shortcut"><span>搜索会话</span><span><kbd>⌘</kbd> <kbd>K</kbd></span></div>'
    case 'dc-ui/button':
      return `<div class="cc-row">${btn('运行', 'data-loading', 'cc-primary', 'play')}${copyButton}</div>`
    case 'dc-ui/form-actions':
      return `<form class="cc-stack" data-save><label for="${id}">提示词名称</label><input id="${id}" name="title" value="整理会议记录" required><div class="cc-actions"><button class="cc-btn" type="reset">还原</button><button class="cc-btn cc-primary">保存更改</button></div></form>`
    case 'input':
      return `<div class="cc-stack"><input aria-label="会话名称" placeholder="输入会话名称"><input aria-label="只读工作区名称" value="默认工作区" disabled></div>`
    case 'input-group':
      return `<div class="cc-input-group">${icon('search')}<input type="search" aria-label="搜索模型" placeholder="搜索模型"></div>`
    case 'textarea':
      return `<label class="cc-stack">系统提示词<textarea rows="2" placeholder="描述助手的工作方式…"></textarea></label>`
    case 'label':
      return `<label class="cc-stack" for="${id}">显示名称 <input id="${id}" placeholder="本地工作区"></label>`
    case 'field':
      return `<fieldset><legend>索引范围</legend>${check('当前工作区', 'checked')}${check('附加的文档')}<small>选择参与本地检索的文件。</small></fieldset>`
    case 'form':
      return modelForm(id)
    case 'checkbox':
      return `<div class="cc-stack">${check('包含附件', 'checked')}${check('包含历史记录')}${check('包含归档', 'disabled')}</div>`
    case 'radio-group':
      return `<fieldset><legend>启动页面</legend>${check('恢复上次会话', 'checked', 'radio', id)}${check('开始新对话', '', 'radio', id)}</fieldset>`
    case 'switch':
      return switchRow('发送声音', '', false)
    case 'select':
      return `<label class="cc-stack">默认模型<select>${modelNames.map((model) => `<option>${model}</option>`).join('')}</select></label>`
    case 'combobox':
      return `<label class="cc-stack">查找模型<input placeholder="输入或选择模型" list="${id}"><datalist id="${id}">${modelNames.map((name) => `<option value="${name}"></option>`).join('')}</datalist></label>`
    case 'slider':
      return `<label class="cc-range"><span>采样温度 <output>0.7</output></span><input type="range" min="0" max="2" step="0.1" value="0.7" data-range></label>`
    case 'calendar':
      return `<div class="cc-calendar" data-year="2026" data-month="11" data-selected="2026-12-03"></div>`
    case 'dc-ui/form':
      return modelForm(id, '提交配置')
    case 'dc-ui/choice-group':
      return `<fieldset><legend>可用工具</legend>${check('搜索', 'checked')}${check('工作区')}</fieldset><fieldset><legend>执行模式</legend>${check('逐次确认', 'checked', 'radio', id)}${check('只读', '', 'radio', id)}</fieldset>`
    case 'dc-ui/toggle-row':
      return switchRow('自动生成标题', '首轮对话后更新会话名称。')
    case 'dialog':
      return open('重命名会话', 'rename', 'pencil')
    case 'alert-dialog':
      return open('移除附件…', 'remove', 'trash-2')
    case 'sheet':
      return open('查看文件详情', 'file', 'panel-right')
    case 'dropdown-menu':
      return listMenu('会话操作', [['重命名', 'F2'], ['复制链接'], ['归档']])
    case 'context-menu':
      return `<div data-context><span class="cc-context-target" tabindex="0">${icon('mouse-pointer-2')} 右键查看操作</span>${listMenu('打开菜单', [['复制路径'], ['查看属性']])}</div>`
    case 'popover':
      return `<details class="cc-menu"><summary>采样参数</summary><div class="cc-menu-content">${switchRow('流式输出', '')}<label>随机性<select><option>均衡</option><option>精确</option></select></label></div></details>`
    case 'tooltip':
    case 'dc-ui/tooltip':
      return `<span class="cc-tip-wrap"><button type="button" class="cc-btn cc-icon" aria-describedby="${id}" aria-label="复制内容" data-copy>${icon('copy')}</button><span class="cc-tip" role="tooltip" id="${id}">复制内容${key.includes('/') ? ' · ⌘ C' : ''}</span></span>`
    case 'hover-card':
      return `<span class="cc-tip-wrap"><button type="button" class="cc-btn cc-linklike" aria-describedby="${id}">@工作区助手</button><span class="cc-tip cc-hovercard" id="${id}" role="tooltip"><strong>工作区助手</strong><small>读取文件与整理笔记</small></span></span>`
    case 'menubar':
      return `<div class="cc-row">${listMenu('文件', [['新建笔记'], ['导出']])}${listMenu('编辑', [['全选'], ['查找']])}</div>`
    case 'dc-ui/confirm-dialog':
      return open('清空本次记录…', 'clear')
    case 'dc-ui/dropdown-action-item':
      return listMenu('更多操作', [['复制消息', '⌘ C'], ['固定消息'], ['移除消息']])
    case 'dc-ui/popover':
      return `<details class="cc-menu"><summary>通知偏好</summary><div class="cc-menu-content">${switchRow('桌面横幅', '')}${switchRow('提示音', '', false)}</div></details>`
    case 'dc-ui/sheet-panel':
      return open('编辑提示词', 'prompt', 'pencil')
    case 'badge':
      return `<div class="cc-row">${badge('本地')}${badge('已连接', 'cc-good')}${badge('待确认', 'cc-warn')}</div>`
    case 'alert':
      return `<div class="cc-alert" role="status">${icon('info')}<div><strong>索引更新中</strong><small>新文件将在更新完成后可供检索。</small></div></div>`
    case 'empty':
      return `<div class="cc-empty">${icon('inbox', 24)}<strong>暂无收藏</strong><small>收藏的会话会显示在这里。</small></div>`
    case 'skeleton':
      return '<div class="cc-skeleton" aria-label="正在加载内容" role="status"><i></i><i></i><i></i></div>'
    case 'spinner':
      return `<span class="cc-row" role="status">${loader} 正在连接模型</span>`
    case 'progress':
      return '<label class="cc-range"><span>索引文件 <output>68%</output></span><progress value="68" max="100">68%</progress></label>'
    case 'card':
      return `<div class="cc-inset"><p class="cc-line-title">${icon('folder')} 研究笔记</p><small>工作区 · 12 个文件</small></div>`
    case 'aspect-ratio':
      return '<div class="cc-aspect"><span>16 ∶ 9</span></div>'
    case 'avatar':
      return `<div class="cc-row"><span aria-label="工作区助手" class="cc-avatar">${icon('bot', 19)}</span><span aria-label="用户 Lin" class="cc-avatar cc-user">L</span></div>`
    case 'chart':
      return `<figure class="cc-chart"><figcaption>消息数 · 最近 7 天</figcaption><div aria-label="每日消息数" role="list">${[16, 24, 19, 32, 13, 28, 21].map((n, i) => `<span role="listitem" aria-label="${i + 1} 日 ${n} 条" title="${i + 1} 日 · ${n} 条" style="--height:${3 * n}%"></span>`).join('')}</div></figure>`
    case 'table':
      return '<div class="cc-table-scroll"><table><caption>模型用量</caption><thead><tr><th>模型</th><th>调用数</th></tr></thead><tbody><tr><td>Sonnet</td><td>128</td></tr><tr><td>Flash</td><td>64</td></tr></tbody></table></div>'
    case 'item':
      return `<div class="cc-item">${icon('file-text', 20)}<span><strong>项目笔记.md</strong><small>Markdown · 4 KB</small></span>${btn('', 'aria-label="查看文件详情" data-modal="file"', 'cc-icon', 'chevron-right')}</div>`
    case 'dc-ui/badge':
      return `<div class="cc-row">${badge('视觉理解', 'cc-tint')}${badge('工具调用')}${badge('推理')}</div>`
    case 'dc-ui/status-pill':
      return `<div class="cc-row">${badge('就绪', 'cc-good cc-dot')}${badge('运行中', 'cc-tint cc-dot')}${badge('失败', 'cc-bad cc-dot')}</div>`
    case 'dc-ui/empty':
      return `<div class="cc-empty">${icon('search', 22)}<strong>没有匹配的模型</strong>${btn('清除筛选', 'data-empty')}</div>`
    case 'dc-ui/skeleton':
      return '<div class="cc-row" aria-label="正在加载会话列表" role="status"><span class="cc-avatar cc-ghost"></span><span class="cc-skeleton cc-flex"><i></i><i></i></span></div>'
    case 'dc-ui/inline-error':
      return `<div class="cc-alert cc-error">${icon('circle-alert')}<div><strong>模型连接超时</strong><small>请检查模拟连接状态。</small>${btn('重试', 'data-retry')}</div></div>`
    case 'dc-ui/toast':
      return note('预览通知', '研究笔记已导出')
    case 'separator':
      return '<div class="cc-stack"><span>当前会话</span><hr><small>更早的会话</small></div>'
    case 'tabs':
      return `<div data-tabs><div class="cc-tabs" role="tablist" aria-label="会话记录">${['会话', '文件'].map((text, i) => `<button type="button" role="tab" id="${id}-${i}" aria-controls="${id}-panel" aria-selected="${!i}" tabindex="${i ? -1 : 0}">${text}</button>`).join('')}</div><p role="tabpanel" id="${id}-panel" aria-labelledby="${id}-0">研究周报 · 刚刚更新</p></div>`
    case 'accordion':
      return `<div class="cc-disclosures"><details name="${id}" open><summary>默认模型</summary><small>Claude Sonnet</small></details><details name="${id}"><summary>本地模型</summary><small>尚未连接</small></details></div>`
    case 'collapsible':
      return '<details class="cc-disclosure"><summary>工具调用详情</summary><small>搜索工作区 · 找到 3 个文件</small></details>'
    case 'scroll-area':
      return `<div class="cc-scroll" tabindex="0" aria-label="最近会话">${['研究周报', '文档整理', '交互规范', '索引更新', '提示词草稿', '文件检索'].map((name) => `<span>${name}</span>`).join('')}</div>`
    case 'breadcrumb':
      return `<nav class="cc-crumb" aria-label="浏览位置"><button data-modal="file">工作区</button>${icon('chevron-right', 13)}<span aria-current="page">项目笔记</span></nav>`
    case 'navigation-menu':
    case 'sidebar':
      return `<nav class="${key === 'sidebar' ? 'cc-mini-nav' : 'cc-nav'}" aria-label="${key === 'sidebar' ? '侧边导航示例' : '顶部导航示例'}" data-cc-nav>${(key ===
      'sidebar'
        ? [
            ['收件箱', 'inbox'],
            ['收藏', 'star'],
            ['归档', 'archive']
          ]
        : [
            ['概览', 'layout-grid'],
            ['文件', 'folder'],
            ['设置', 'settings']
          ]
      )
        .map(
          ([label, glyph], i) =>
            `<button type="button" ${i === 0 ? 'aria-current="page"' : ''}>${icon(glyph)}${label}</button>`
        )
        .join('')}</nav>`
    case 'dc-ui/section-card':
      return `<div class="cc-inset"><p class="cc-line-title">${icon('bell')} 通知</p>${switchRow('任务完成提醒', '')}</div>`
    default:
      throw new Error(`缺少控件样例 ${key}`)
  }
}

const sheets = {
  rename: [
    '重命名会话',
    '<label>会话名称<input name="value" value="研究周报" required maxlength="64"></label>',
    '保存'
  ],
  file: [
    '文件详情',
    '<dl><dt>名称</dt><dd>项目笔记.md</dd><dt>位置</dt><dd>工作区 / 研究资料</dd><dt>大小</dt><dd>4 KB</dd></dl>',
    '完成'
  ],
  prompt: [
    '编辑提示词',
    '<label>名称<input name="name" value="研究助手" required></label><label>内容<textarea name="prompt" rows="5" required>整理资料并列出引用来源。</textarea></label>',
    '保存'
  ],
  remove: ['移除附件？', '<p>将模拟附件「项目笔记.md」从当前草稿移除。</p>', '移除附件'],
  clear: ['清空本次记录？', '<p>将清空此示例的临时记录。</p>', '确认清空']
}

function calendar(el) {
  const year = Number(el.dataset.year)
  const month = Number(el.dataset.month)
  const first = (new Date(year, month, 1).getDay() + 6) % 7
  const count = new Date(year, month + 1, 0).getDate()
  const cells = Array.from({ length: count }, (_, i) => {
    const date = `${year}-${String(month + 1).padStart(2, '0')}-${String(i + 1).padStart(2, '0')}`
    return `<button type="button" aria-label="${date}" aria-pressed="${el.dataset.selected === date}" data-day="${date}">${i + 1}</button>`
  })
  el.innerHTML = `<div class="cc-month"><button data-month-delta="-1" aria-label="上个月">‹</button><strong>${year} 年 ${month + 1} 月</strong><button data-month-delta="1" aria-label="下个月">›</button></div><div class="cc-days">${[...'一二三四五六日'].map((s) => `<small>${s}</small>`).join('')}${'<span></span>'.repeat(first)}${cells.join('')}</div>`
}

export function mountCatalog(host, ui) {
  const abort = new AbortController()
  const { signal } = abort
  const timers = new Set()
  const later = (fn, ms) => {
    const id = setTimeout(() => {
      timers.delete(id)
      fn()
    }, ms)
    timers.add(id)
  }
  const categories = families.map(([name]) => name)
  const escape = ui.escape
  host.innerHTML = `<div class="cc-catalog"><header class="cc-lead"><div><h1>控件目录</h1><p>46 个基础组件族与 17 个 DeepChat 封装</p></div><label class="cc-search">${ui.icon('search', 16)}<input type="search" placeholder="搜索名称或目录…" aria-label="搜索控件"></label></header>
    <div class="cc-filters"><div class="cc-segment" data-sources aria-label="组件来源">${[
      ['全部', 'all'],
      ['基础组件', 'shadcn'],
      ['DeepChat 封装', 'dc-ui']
    ]
      .map(
        ([name, value], i) =>
          `<button type="button" data-source="${value}" aria-pressed="${!i}">${name}</button>`
      )
      .join(
        ''
      )}</div><select aria-label="控件类别" data-category><option value="">所有类别</option>${categories.map((n) => `<option>${n}</option>`).join('')}</select><output class="cc-count" aria-live="polite"></output></div>
    ${categories
      .map(
        (name) =>
          `<section class="cc-section"><h2>${name}</h2><div class="cc-grid">${controls
            .filter((c) => c.group === name)
            .map(
              (c) =>
                `<article class="cc-card" id="${c.anchor}" data-component="${c.id}" tabindex="-1"><header><h3>${c.title}</h3><code>${c.id}</code></header><div class="cc-demo">${example(c, ui)}</div></article>`
            )
            .join('')}</div></section>`
      )
      .join('')}
    <div hidden class="cc-no-results"><strong>没有匹配的控件</strong><button type="button" class="cc-btn" data-clear>清除筛选</button></div><dialog class="cc-dialog"></dialog></div>`
  const root = host.querySelector('.cc-catalog')
  const dialog = root.querySelector('dialog')
  const search = root.querySelector('.cc-search input')
  const group = root.querySelector('[data-category]')
  const cards = Array.from(root.querySelectorAll('[data-component]'))
  const byId = new Map(controls.map((c) => [c.id, c]))
  let source = 'all'
  root.querySelectorAll('.cc-calendar').forEach(calendar)

  function filter() {
    const query = search.value.toLocaleLowerCase().trim()
    let count = 0
    for (const tile of cards) {
      const c = byId.get(tile.dataset.component)
      const match =
        (source === 'all' || c.id.startsWith(`${source}/`)) &&
        (!group.value || group.value === c.group) &&
        `${c.id} ${c.title} ${c.alias} ${c.group}`.toLowerCase().includes(query)
      tile.hidden = !match
      if (match) count++
    }
    root.querySelectorAll('.cc-section').forEach((section) => {
      section.hidden = !section.querySelector('.cc-card:not([hidden])')
    })
    root.querySelector('.cc-count').textContent = `${count} 项`
    root.querySelector('.cc-no-results').hidden = count > 0
    for (const b of root.querySelectorAll('[data-source]'))
      b.setAttribute('aria-pressed', String(b.dataset.source === source))
  }
  filter()

  function selectTab(btn) {
    const tabs = btn.closest('[data-tabs]')
    const buttons = [...tabs.querySelectorAll('[role="tab"]')]
    buttons.forEach((b) => {
      b.setAttribute('aria-selected', String(b === btn))
      b.tabIndex = b === btn ? 0 : -1
    })
    const panel = tabs.querySelector('[role="tabpanel"]')
    panel.setAttribute('aria-labelledby', btn.id)
    panel.textContent = buttons.indexOf(btn) ? '项目笔记.md · 4 KB' : '研究周报 · 刚刚更新'
  }

  function showModal(kind) {
    const [title, body, action] = sheets[kind]
    const destructive = kind === 'clear' || kind === 'remove'
    dialog.dataset.sheet = String(kind === 'file' || kind === 'prompt')
    dialog.setAttribute('aria-labelledby', 'cc-dialog-title')
    dialog.innerHTML = `<form method="dialog" class="cc-modal-form"><header><h2 id="cc-dialog-title">${title}</h2><button type="button" class="cc-close" aria-label="关闭" data-cancel>${ui.icon('x', 16)}</button></header><div class="cc-modal-body">${body}</div><footer><button type="button" class="cc-btn" data-cancel>取消</button><button class="cc-btn ${destructive ? 'cc-danger' : 'cc-primary'}" value="confirm">${action}</button></footer></form>`
    dialog.returnValue = ''
    dialog.showModal()
    if (destructive) dialog.querySelector('footer [data-cancel]').focus()
  }
  dialog.addEventListener(
    'close',
    () => {
      if (dialog.returnValue === 'confirm') ui.toast('已应用示例操作')
    },
    { signal }
  )
  root.addEventListener(
    'input',
    (e) => {
      if (e.target === search) filter()
      if (e.target.matches('[data-range]'))
        e.target.closest('label').querySelector('output').textContent = e.target.value
    },
    { signal }
  )
  group.addEventListener('change', filter, { signal })
  root.addEventListener(
    'submit',
    (e) => {
      if (!e.target.matches('[data-save]')) return
      e.preventDefault()
      ui.toast('示例配置已保存')
    },
    { signal }
  )
  function context(e) {
    const target = e.target.closest('[data-context]')
    if (!target) return
    e.preventDefault()
    const menu = target.querySelector('details')
    menu.open = true
    menu.querySelector('button').focus()
  }
  root.addEventListener('contextmenu', context, { signal })
  root.addEventListener(
    'keydown',
    (e) => {
      if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) context(e)
      const menu = e.target.closest('.cc-menu[open]')
      if (e.key === 'Escape' && menu) {
        menu.open = false
        menu.querySelector('summary').focus()
      }
      if (
        e.target.matches('[role="tab"]') &&
        ['ArrowRight', 'ArrowLeft', 'Home', 'End'].includes(e.key)
      ) {
        const tabs = [...e.target.parentElement.querySelectorAll('button')]
        const i = tabs.indexOf(e.target)
        const next =
          e.key === 'Home'
            ? 0
            : e.key === 'End'
              ? tabs.length - 1
              : (i + (e.key === 'ArrowRight' ? 1 : -1) + tabs.length) % tabs.length
        e.preventDefault()
        selectTab(tabs[next])
        tabs[next].focus()
      }
    },
    { signal }
  )
  root.addEventListener(
    'click',
    async (e) => {
      const btn = e.target.closest('button')
      for (const menu of root.querySelectorAll('.cc-menu[open]'))
        if (!menu.contains(e.target)) menu.open = false
      if (!btn) return
      if (btn.hasAttribute('data-source')) {
        source = btn.dataset.source
        filter()
      } else if (btn.hasAttribute('data-clear')) {
        source = 'all'
        search.value = ''
        group.value = ''
        filter()
        search.focus()
      } else if (btn.hasAttribute('data-modal')) showModal(btn.dataset.modal)
      else if (btn.hasAttribute('data-cancel')) dialog.close('cancel')
      else if (btn.hasAttribute('data-note')) {
        const menu = btn.closest('details')
        if (menu) {
          menu.open = false
          menu.querySelector('summary').focus()
        }
        ui.toast(btn.dataset.note)
      } else if (btn.hasAttribute('data-copy')) {
        try {
          await navigator.clipboard.writeText('研究周报')
          if (!signal.aborted) ui.toast('已复制示例文本')
        } catch {
          if (!signal.aborted) ui.dialog('复制示例文本', `<p>${escape('研究周报')}</p>`)
        }
      } else if (btn.hasAttribute('data-loading')) {
        const label = btn.innerHTML
        btn.disabled = true
        btn.innerHTML = '<span class="cc-spinner"></span>运行中'
        later(() => {
          btn.disabled = false
          btn.innerHTML = label
          ui.toast('模拟任务已完成')
        }, 900)
      } else if (btn.hasAttribute('data-toggle'))
        btn.setAttribute('aria-pressed', String(btn.getAttribute('aria-pressed') !== 'true'))
      else if (btn.closest('[data-segment]'))
        btn.parentElement
          .querySelectorAll('button')
          .forEach((b) => b.setAttribute('aria-pressed', String(b === btn)))
      else if (btn.closest('[data-cc-nav]')) {
        btn.parentElement.querySelector('[aria-current]')?.removeAttribute('aria-current')
        btn.setAttribute('aria-current', 'page')
      } else if (btn.matches('[role="tab"]')) selectTab(btn)
      else if (btn.hasAttribute('data-retry'))
        btn.closest('.cc-demo').innerHTML =
          '<span class="cc-badge cc-good" role="status">已连接</span>'
      else if (btn.hasAttribute('data-empty'))
        btn.closest('.cc-demo').innerHTML =
          '<div class="cc-inset" role="status"><strong>Claude Sonnet</strong><small>可用模型</small></div>'
      else if (btn.hasAttribute('data-month-delta') || btn.hasAttribute('data-day')) {
        const el = btn.closest('.cc-calendar')
        const delta = btn.dataset.monthDelta
        if (delta) {
          const date = new Date(
            Number(el.dataset.year),
            Number(el.dataset.month) + Number(delta),
            1
          )
          el.dataset.year = date.getFullYear()
          el.dataset.month = date.getMonth()
        } else el.dataset.selected = btn.dataset.day
        calendar(el)
        el.querySelector(delta ? `[data-month-delta="${delta}"]` : '[aria-pressed="true"]').focus()
      }
    },
    { signal }
  )
  const target = byId.get(new URL(location.href).searchParams.get('component'))
  if (target)
    later(() => {
      const tile = root.querySelector(`#${target.anchor}`)
      tile.focus({ preventScroll: true })
      tile.scrollIntoView({ block: 'center' })
    }, 0)
  return () => {
    abort.abort()
    for (const id of timers) clearTimeout(id)
    if (dialog.open) dialog.close()
  }
}

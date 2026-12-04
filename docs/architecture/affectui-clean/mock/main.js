import './shell.css'
import './themes.css'
import logo from '../../../../src/renderer/src/assets/splash/logo-v3-light.svg?inline'
import { icon } from './icons.js'
import { mountChat } from './chat.js'
import { mountWorkspace, mountInspector } from './inspector.js'
import { mountScreen } from './screens.js'
import { mountCatalog } from './catalog.js'

const app = document.querySelector('#app')
const narrow = matchMedia('(max-width: 760px)')
const floatingContext = matchMedia('(max-width: 940px)')
const systemDark = matchMedia('(prefers-color-scheme: dark)')
const sessions = new Map([['chat', '交互设计评审'], ['chat/tokens', '主题令牌'], ['chat/providers', '供应商配置']])
const views = [
  ['workspace', '工作区', 'folder-open'], ['plugins', '插件中心', 'puzzle'],
  ['catalog', '控件目录', 'layout-grid'], ['windows', '附属窗口', 'panels-top-left'], ['welcome', '欢迎页', 'compass']
]
const labels = { chat: '对话', new: '新对话', settings: '设置', ...Object.fromEntries(views.map(([key, name]) => [key, name])) }
const escape = value => String(value ?? '').replace(/[&<>"']/g, ch => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[ch])
const readTheme = () => { try { return localStorage.getItem('deepchat.mock.theme') } catch { return null } }
let preference = ['light','dark','system'].includes(readTheme()) ? readTheme() : 'system'
let route = '', page = '', inspectorTab = 'files', showContext = !floatingContext.matches
let disposePage, disposeContext, toastTimer

function iconButton(action, glyph, label) {
  return `<button type="button" class="app-icon-button" data-action="${action}" aria-label="${label}" title="${label}">${icon(glyph)}</button>`
}
function navLink(path, text, glyph) {
  return `<a class="app-navitem" href="#${escape(path)}" data-app-route="${escape(path)}">${icon(glyph)}<span>${escape(text)}</span></a>`
}
app.innerHTML = `
  <div class="app-review"><span>DeepChat 界面评审 · affectUI Clean</span>${iconButton('theme','sun-moon','切换亮暗外观')}</div>
  <div class="app-frame" data-nav="${narrow.matches ? 'closed' : 'open'}"><button class="app-scrim" aria-label="收起导航" data-action="hide-nav" tabindex="-1"></button>
    <aside class="app-sidebar" id="app-sidebar" aria-label="主导航"><div class="app-brandrow"><a class="app-brand" href="#chat"><img alt="" src="${logo}">DeepChat</a>${iconButton('hide-nav','panel-left-close','收起导航')}</div>
      <nav class="app-navscroll"><a class="app-newchat" href="#new" data-app-route="new">${icon('square-pen')}新对话<kbd>⌘ ⇧ O</kbd></a><button data-action="search" class="app-navitem">${icon('search')}搜索<kbd>⌘ K</kbd></button>
      <div class="app-navgroup">工作台</div>${views.slice(0,2).map(([id,text,glyph]) => navLink(id,text,glyph)).join('')}
      <div class="app-navgroup">最近会话</div><div id="recent"></div>
      <div class="app-navgroup">界面评审</div>${views.slice(2).map(([id,text,glyph]) => navLink(id,text,glyph)).join('')}</nav>
      <div class="app-navfoot">${navLink('settings','设置','settings')}<button type="button" class="app-account" data-action="profile"><span class="account-mark">D</span><span>本地工作空间</span>${icon('chevrons-up-down',14)}</button></div></aside>
    <div class="app-stage"><header class="app-topbar"><div class="app-crumb">${iconButton('show-nav','panel-left-open','打开导航')}<span id="section-name"></span>${icon('chevron-right',13)}<strong id="page-title"></strong></div><div class="app-topactions">${iconButton('search','search','搜索页面和会话')}${iconButton('context','panel-right','会话上下文')}</div></header>
    <div class="app-body"><main class="app-content" id="view"></main><aside class="app-context" id="context" aria-label="会话上下文" hidden></aside></div></div></div>
  <dialog class="app-modal" aria-labelledby="modal-title"><div class="app-modal-head"><h2 id="modal-title"></h2>${iconButton('dismiss','x','关闭对话框')}</div><div class="app-modal-body"></div></dialog><div class="app-toast" role="status" aria-live="polite"></div>`
const frame = app.querySelector('.app-frame'), view = app.querySelector('#view'), context = app.querySelector('#context')
const modal = app.querySelector('dialog'), contextButton = app.querySelector('[data-action="context"]')
const stage = app.querySelector('.app-stage'), sidebar = app.querySelector('.app-sidebar')
const showNav = app.querySelector('[data-action="show-nav"]')
const hideNav = sidebar.querySelector('[data-action="hide-nav"]')
showNav.setAttribute('aria-controls', sidebar.id)

function setNav(open, moveFocus = false) {
  frame.dataset.nav = open ? 'open' : 'closed'
  stage.inert = open && narrow.matches
  showNav.setAttribute('aria-expanded', String(open))
  if (moveFocus) (open ? hideNav : showNav).focus()
}
function closeNarrowNav() {
  if (narrow.matches && frame.dataset.nav === 'open') setNav(false, true)
}

function updateTheme() {
  const dark = preference === 'dark' || (preference === 'system' && systemDark.matches)
  document.documentElement.dataset.theme = dark ? 'dark' : 'light'
  const button = app.querySelector('[data-action="theme"]')
  button.innerHTML = icon(dark ? 'moon' : 'sun', 15)
  button.title = `当前${dark ? '深' : '浅'}色，点击切换`
}
function setTheme(value) {
  if (!['system','dark','light'].includes(value)) return
  preference = value
  try { localStorage.setItem('deepchat.mock.theme', value) } catch { /* file previews can disable storage */ }
  updateTheme()
}
function go(path) {
  if (modal.open) modal.close()
  closeNarrowNav()
  if (route !== path) location.hash = path
}
function dialog(title, html) {
  modal.querySelector('h2').textContent = title
  const body = modal.querySelector('.app-modal-body')
  body.innerHTML = html
  if (!modal.open) modal.showModal()
  return body
}
function toast(text) {
  const field = app.querySelector('.app-toast')
  field.textContent = text
  clearTimeout(toastTimer)
  toastTimer = setTimeout(() => { field.textContent = '' }, 2500)
}
function renderNav() {
  app.querySelector('#recent').innerHTML = [...sessions].map(([path,title]) => navLink(path,title,'message-square')).join('')
  for (const item of app.querySelectorAll('[data-app-route]')) {
    const target = item.dataset.appRoute
    const active = target === route || (target === page && page !== 'chat')
    if (active) item.setAttribute('aria-current','page')
    else item.removeAttribute('aria-current')
  }
}
function title(text) {
  app.querySelector('#page-title').textContent = text
  document.title = `${text} · DeepChat · affectUI Clean`
  if (route.startsWith('chat/session-') && sessions.get(route) !== text) { sessions.set(route,text); renderNav() }
}
function renderContext() {
  disposeContext?.()
  disposeContext = undefined
  context.replaceChildren()
  const chatVisible = page === 'chat' || page === 'new'
  contextButton.hidden = !chatVisible
  contextButton.setAttribute('aria-expanded', String(chatVisible && showContext))
  context.hidden = !(chatVisible && showContext)
  if (!context.hidden) disposeContext = mountInspector(context,ui,inspectorTab)
}
const ui = { icon, escape, go, toast, dialog, title, setTheme, getTheme: () => preference,
  openInspector(tab = 'files') { showContext = true; inspectorTab = tab; renderContext() },
  closeInspector() { showContext = false; renderContext() }
}
function render() {
  if (modal.open) modal.close()
  closeNarrowNav()
  disposePage?.()
  disposePage = undefined
  view.replaceChildren()
  const requested = location.hash.slice(1) || 'chat'
  try { route = decodeURIComponent(requested) } catch { route = 'chat' }
  page = route.split('/')[0]
  if (!Object.hasOwn(labels,page)) { route = 'chat'; page = 'chat' }
  const chatVisible = page === 'chat' || page === 'new'
  view.dataset.page = chatVisible ? 'chat' : page
  view.scrollTop = 0
  app.querySelector('#section-name').textContent = chatVisible ? '会话' : ['catalog','windows','welcome'].includes(page) ? '界面评审' : '工作台'
  title(sessions.get(route) || labels[page]); renderNav(); renderContext()
  const mount = chatVisible ? mountChat : page === 'catalog' ? mountCatalog : page === 'workspace' ? mountWorkspace : mountScreen
  disposePage = mount(view,ui,route)
}
function openSearch() {
  const entries = [...sessions].map(([path,text]) => [path,text,'message-square','会话']).concat(views.map(([path,text,glyph]) => [path,text,glyph,'页面']), [['settings','设置','settings','页面'],['new','新对话','square-pen','操作']])
  const body = dialog('搜索页面和会话','<input class="app-search" type="search" aria-label="搜索词" placeholder="输入会话或页面名称…"><ul class="app-results"></ul>')
  const input = body.querySelector('input'), list = body.querySelector('ul')
  function filter() {
    const matches = entries.filter(([,text]) => text.includes(input.value.trim()))
    list.innerHTML = matches.map(([path,text,glyph,group]) => `<li><a class="app-navitem" href="#${escape(path)}">${icon(glyph)}${escape(text)}<small>${group}</small></a></li>`).join('') || '<li>没有匹配结果</li>'
  }
  input.addEventListener('input',filter)
  input.addEventListener('keydown',event => {
    if (event.key === 'ArrowDown' || event.key === 'Enter') {
      const first = list.querySelector('a')
      if (first) { event.preventDefault(); event.key === 'Enter' ? first.click() : first.focus() }
    }
  })
  filter(); input.focus()
}
app.addEventListener('click',event => {
  const link = event.target.closest('a[href^="#"]')
  if (link) { if (modal.open) modal.close(); closeNarrowNav() }
  const control = event.target.closest('.app-review [data-action], .app-sidebar [data-action], .app-scrim, .app-topbar [data-action], .app-modal-head [data-action]')
  if (!control) return
  switch (control.dataset.action) {
    case 'show-nav': setNav(true, true); break
    case 'hide-nav': setNav(false, true); break
    case 'search': openSearch(); break
    case 'theme': setTheme(document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark'); break
    case 'context': showContext = !showContext; renderContext(); break
    case 'dismiss': modal.close(); break
    case 'profile': dialog('本地工作空间',navLink('settings','工作空间设置','settings') + navLink('welcome','打开欢迎页','compass')); break
  }
})
modal.addEventListener('click',event => { if (event.target === modal && !event.target.closest('.app-modal-body')) { const box = modal.getBoundingClientRect(); if (event.clientX < box.left || event.clientX > box.right || event.clientY < box.top || event.clientY > box.bottom) modal.close() } })
document.addEventListener('keydown',event => {
  if (event.defaultPrevented || event.isComposing) return
  if (event.key === 'Escape' && !modal.open && narrow.matches && frame.dataset.nav === 'open') {
    event.preventDefault()
    closeNarrowNav()
    return
  }
  if (!(event.metaKey || event.ctrlKey)) return
  if (event.key.toLowerCase() === 'k') { event.preventDefault(); openSearch() }
  if (event.shiftKey && event.key.toLowerCase() === 'o') { event.preventDefault(); go('new') }
})
narrow.addEventListener('change', () => {
  const focusWillBeHidden = narrow.matches
    ? sidebar.contains(document.activeElement)
    : document.activeElement === showNav
  setNav(!narrow.matches, focusWillBeHidden)
})
floatingContext.addEventListener('change', () => { showContext = !floatingContext.matches; renderContext() })
systemDark.addEventListener('change',updateTheme)
window.addEventListener('hashchange',render)
setNav(!narrow.matches)
updateTheme(); render()

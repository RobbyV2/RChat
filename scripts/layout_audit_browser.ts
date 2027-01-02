// Run with bun scripts/layout_audit_browser.ts [base url] against a fresh instance (it registers
// its own accounts; the first becomes the site admin) and Playwright Chromium installed. Opens every
// screen and dialog on a desktop and a phone, in the dark and the light theme, and fails on
// overflow, overlap and safe-area faults (lib/layout_check.ts) and on spacing faults: unevenly
// padded surfaces, gaps and padding off the spacing scale, centered rows whose children do not
// share one center line, group headings as close to the block above them as to their own rows,
// and radios or checks off the middle of their row's first line (lib/layout_audit.ts).
// SCENES=a,b runs only those scenes, FRAMES=a,b only those frames (the `-vintage` frames open
// in the vintage style). FRAMES=small-zoom tests a 320px phone with 200% app text.
// LAYOUT_SHOTS=<dir> saves the measured screens on a disposable test instance.
import { chromium, type BrowserContext, type Page } from 'playwright-core'
import { auditIssues, describeAudit } from '../apps/web/app/lib/layout_audit'
import { describeIssue, layoutIssues } from '../apps/web/app/lib/layout_check'
import { openAccountMenu, openAccountSettings } from './browser_account'
import { measure, settlePanels } from './layout_audit_measure'

const BASE = process.argv[2] ?? 'http://127.0.0.1:4670'
const PASSWORD = 'layout-audit-password-9'
const ONLY = (process.env.SCENES ?? '').split(',').filter(Boolean)
const ONLY_FRAMES = (process.env.FRAMES ?? '').split(',').filter(Boolean)

async function api(method: string, path: string, body?: unknown, token?: string) {
  const res = await fetch(`${BASE}/api/v1${path}`, {
    method,
    headers: {
      'Content-Type': 'application/json',
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  const text = await res.text()
  if (!res.ok) throw new Error(`${method} ${path} ${res.status} ${text.slice(0, 200)}`)
  return text ? JSON.parse(text) : null
}

const account = async (username: string): Promise<string> => {
  try {
    return (
      await api('POST', '/auth/register', {
        username,
        password: PASSWORD,
        avatar_kind: 'identicon',
      })
    ).token
  } catch {
    return (await api('POST', '/auth/login', { username, password: PASSWORD })).token
  }
}

interface Seed {
  token: string
  friend: string
  club: string
  general: number
  gate: string
  gateChannel: number
}

async function seed(): Promise<Seed> {
  const token = await account('audit-owner')
  const friend = await account('audit-friend')
  let club
  try {
    club = await api('POST', '/servers', { name: 'audit-club' }, token)
  } catch {
    club = await api('GET', '/servers/audit-club', undefined, token)
  }
  const general = club.channels.find((c: { kind: string }) => c.kind === 'text').id
  await api('PATCH', `/channels/${general}`, { topic: 'Audit topic line' }, token)
  const { automations } = await api('GET', `/servers/${club.name}/automations`, undefined, token)
  if (!automations.length)
    await api(
      'POST',
      `/servers/${club.name}/automations`,
      {
        body: {
          name: 'Audit greeting',
          trigger: { type: 'message_sent', channels: 'all' },
          conditions: [{ type: 'keywords', list: ['hello'] }],
          actions: [{ aid: 'n', type: 'notify', text: 'Hello there' }],
        },
      },
      token
    )
  const hello = await api(
    'POST',
    `/channels/${general}/messages`,
    { content: 'Audit hello' },
    token
  )
  await api('PUT', `/messages/${hello.id}/reactions/${encodeURIComponent('👍')}`, undefined, token)
  await api('POST', `/messages/${hello.id}/thread`, { content: 'Audit reply' }, token)
  if (!(await api('GET', '/me/reminders', undefined, token)).length)
    await api(
      'POST',
      '/me/reminders',
      { due_at: Math.floor(Date.now() / 1000) + 86_400, note: 'Audit reminder' },
      token
    )
  let gate
  try {
    gate = await api('POST', '/servers', { name: 'audit-gate' }, friend)
    await api(
      'PUT',
      `/servers/${gate.name}/onboarding`,
      {
        enabled: true,
        rules: { intro: 'Read these first', items: [{ id: 'kind', text: 'Be kind' }] },
        questions: [
          {
            id: 'why',
            title: 'What brings you here?',
            kind: 'single',
            required: true,
            when: 'before',
            options: [
              { id: 'art', label: 'Art' },
              { id: 'music', label: 'Music' },
            ],
          },
        ],
      },
      friend
    )
    await api('POST', `/servers/${gate.name}/join`, {}, token)
  } catch {
    gate = await api('GET', '/servers/audit-gate', undefined, token)
  }
  const gateChannel = gate.channels.find((c: { kind: string }) => c.kind === 'text').id
  return { token, friend, club: club.name, general, gate: gate.name, gateChannel }
}

async function friendInClub(s: Seed) {
  const token = s.friend
  const me = await api('GET', '/me', undefined, token)
  const member = me.servers.some((server: { name: string }) => server.name === s.club)
  if (!member) await api('POST', `/servers/${s.club}/join`, {}, token)
  return {
    token,
    leaveIfNew: async () => {
      if (!member) await api('POST', `/servers/${s.club}/leave`, {}, token)
    },
  }
}

interface Frame {
  name: string
  width: number
  height: number
  theme: 'dark' | 'light' | 'black'
  phone: boolean
  zoom?: number
  touch?: boolean
  // The app style the frame opens in; Standard when absent.
  style?: 'vintage'
}

const isTouch = (f: Frame) => f.touch ?? f.phone

const FRAMES: Frame[] = [
  { name: 'desktop-black', width: 1280, height: 800, theme: 'black', phone: false },
  { name: 'phone-black', width: 390, height: 844, theme: 'black', phone: true },
  { name: 'desktop-dark', width: 1280, height: 800, theme: 'dark', phone: false },
  { name: 'desktop-light', width: 1280, height: 800, theme: 'light', phone: false },
  { name: 'phone-dark', width: 390, height: 844, theme: 'dark', phone: true },
  { name: 'phone-light', width: 390, height: 844, theme: 'light', phone: true },
  { name: 'small-zoom', width: 320, height: 568, theme: 'dark', phone: true, zoom: 2 },
  { name: 'zfold-cover-dark', width: 344, height: 882, theme: 'dark', phone: true },
  { name: 'duo-folded-dark', width: 390, height: 700, theme: 'dark', phone: true },
  { name: 'duo-folded-black', width: 390, height: 700, theme: 'black', phone: true },
  {
    name: 'duo-expanded-black',
    width: 952,
    height: 669,
    theme: 'black',
    phone: false,
    touch: true,
  },
  { name: 'zfold-unfolded-dark', width: 717, height: 829, theme: 'dark', phone: true },
  { name: 'zfold-wide-dark', width: 768, height: 829, theme: 'dark', phone: false, touch: true },
  { name: 'duo-unfolded-dark', width: 820, height: 1080, theme: 'dark', phone: false, touch: true },
  {
    name: 'phone-landscape-dark',
    width: 844,
    height: 390,
    theme: 'dark',
    phone: false,
    touch: true,
  },
  {
    name: 'desktop-dark-vintage',
    width: 1280,
    height: 800,
    theme: 'dark',
    phone: false,
    style: 'vintage',
  },
  {
    name: 'desktop-light-vintage',
    width: 1280,
    height: 800,
    theme: 'light',
    phone: false,
    style: 'vintage',
  },
  {
    name: 'phone-dark-vintage',
    width: 390,
    height: 844,
    theme: 'dark',
    phone: true,
    style: 'vintage',
  },
  {
    name: 'phone-light-vintage',
    width: 390,
    height: 844,
    theme: 'light',
    phone: true,
    style: 'vintage',
  },
]

type Scene = (page: Page, s: Seed, f: Frame) => Promise<void | 'skip'>

const settle = (page: Page, ms = 700) => page.waitForTimeout(ms)

async function transferOptions(page: Page) {
  await page.goto(`${BASE}/`, { waitUntil: 'domcontentloaded' })
  await page.locator('[data-p2p-home]').getByRole('button', { name: 'Transfer P2P' }).click()
  return page.getByRole('dialog', { name: 'Transfer P2P' })
}

const openMenu = async (page: Page) => {
  const menu = page.locator('[aria-label="Menu"]:visible').first()
  if (await menu.count()) {
    await menu.click()
    await settle(page, 500)
  }
}

const channel: Scene = async (page, s) => {
  await page.goto(`${BASE}/s/${s.club}/${s.general}/`, { waitUntil: 'domcontentloaded' })
  await page.getByText('Audit hello').first().waitFor({ timeout: 30000 })
  await settle(page)
}

const press = async (page: Page, f: Frame, target: ReturnType<Page['locator']>) => {
  if (isTouch(f)) {
    // Scroll the message into view and wait for the sheet or keyboard to finish moving.
    await target.click({ trial: true })
    const box = await target.boundingBox()
    if (!box) throw new Error('nothing to press')
    const cdp = await page.context().newCDPSession(page)
    const points = [{ x: box.x + box.width / 2, y: box.y + box.height / 2 }]
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: points })
    await page.waitForTimeout(900)
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    await cdp.detach()
  } else await target.click({ button: 'right' })
  await settle(page)
}

async function swipe(
  page: Page,
  x: number,
  endX: number,
  y: number,
  halfway?: () => Promise<void>
) {
  const cdp = await page.context().newCDPSession(page)
  const send = (type: 'touchStart' | 'touchMove', at: number) =>
    cdp.send('Input.dispatchTouchEvent', { type, touchPoints: [{ x: at, y }] })
  try {
    await send('touchStart', x)
    await send('touchMove', (x + endX) / 2)
    await halfway?.()
    await send('touchMove', endX)
  } finally {
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    await cdp.detach()
  }
}

const settings =
  (section?: string): Scene =>
  async (page, s) => {
    await channel(page, s, FRAMES[0])
    await openMenu(page)
    await openAccountSettings(page)
    const panel = page.getByRole('dialog', { name: 'Settings', exact: true })
    await panel.waitFor({ timeout: 15000 })
    if (section) {
      await panel.locator(`[data-settings-section="${section}"]`).click()
      await panel.locator(`[data-section-body="${section}"]`).waitFor()
    }
    await settle(page)
  }

const serverSettings =
  (section?: string): Scene =>
  async (page, s, f) => {
    await channel(page, s, f)
    await openMenu(page)
    await page.locator('[aria-label="Server settings"]:visible').first().click()
    await page.getByRole('dialog').last().waitFor({ timeout: 15000 })
    if (section) await page.locator(`[data-settings-section="${section}"]:visible`).first().click()
    await settle(page)
  }

const presetBuilder =
  (preset: string): Scene =>
  async (page, s, f) => {
    await serverSettings('automations')(page, s, f)
    const section = page.locator('[data-automations-section]:visible').first()
    await section.getByRole('button', { name: 'Presets' }).click()
    await page.locator(`[data-preset="${preset}"]`).getByRole('button', { name: 'Set up' }).click()
    await page.locator('[data-automation-builder]:visible').first().waitFor({ timeout: 15000 })
    await settle(page)
  }

// A server the owner has joined and not finished joining: its banner, or its steps.
const gate =
  (steps: boolean): Scene =>
  async (page, s) => {
    await page.goto(`${BASE}/s/${s.gate}/${s.gateChannel}/`, { waitUntil: 'domcontentloaded' })
    const banner = page.locator('[data-join-banner]:visible').first()
    await banner.waitFor({ timeout: 30000 })
    if (steps) {
      await banner.getByRole('button', { name: 'Finish joining' }).click()
      await page.getByRole('dialog', { name: 'Finish joining' }).waitFor()
    }
    await settle(page)
  }

const admin =
  (path = ''): Scene =>
  async (page, s, f) => {
    if (path) await page.goto(`${BASE}/admin/${path}`, { waitUntil: 'domcontentloaded' })
    else {
      await channel(page, s, f)
      await openMenu(page)
      const menu = await openAccountMenu(page)
      await menu.getByRole('button', { name: 'Site administration', exact: true }).click()
    }
    // The administration bundle can load after Home. A phone hides the section list
    // once a section is selected, so require the requested content itself.
    const section = path.split('/')[0]
    const panel = page.getByRole('dialog', { name: 'Site administration', exact: true })
    await panel
      .locator(section ? `[data-section-body="${section}"]` : '[data-settings-section="overview"]')
      .waitFor({ timeout: 30000 })
    await settle(page)
  }

const SCENES: Record<string, Scene> = {
  home: async page => {
    await page.goto(`${BASE}/`, { waitUntil: 'domcontentloaded' })
    await settle(page, 2500)
  },
  channel: async (page, s, f) => {
    await channel(page, s, f)
    const shell = await page.locator('[data-phone-shell]').evaluate(el => {
      const root = document.documentElement
      return {
        theme: root.dataset.theme,
        overflow: root.scrollHeight - root.clientHeight,
        bottom: el.getBoundingClientRect().bottom - innerHeight,
      }
    })
    if (shell.overflow > 1 || shell.bottom > 1 || (f.theme === 'black' && shell.theme !== 'black'))
      throw new Error(`Unexpected page geometry or theme (${JSON.stringify(shell)})`)
    const topic = page.locator('header [data-topic]:visible').first()
    if (await topic.count()) {
      const label = await topic.locator('[data-topic-text]').first().boundingBox()
      if (!label || label.width < 1 || label.height < 16)
        throw new Error(`The channel topic text is clipped (${JSON.stringify(label)})`)
      if (f.width < 1024) {
        const delta = await topic.evaluate(el => {
          const title = el.querySelector('[data-channel-title]')!.getBoundingClientRect()
          const text = el.querySelector('[data-topic-text]')!.getBoundingClientRect()
          const button = el.getBoundingClientRect()
          const gap = parseFloat(getComputedStyle(document.documentElement).fontSize) / 4
          return Math.max(
            Math.abs(title.left - text.left),
            Math.abs(title.top - button.top - (button.bottom - text.bottom)),
            Math.abs(text.top - title.bottom - gap),
            button.top - title.top,
            text.bottom - button.bottom
          )
        })
        if (delta > 1) throw new Error(`Channel summary alignment differs by ${delta}px`)
      }
    }
    await page
      .locator('[data-thread-chip]:visible')
      .first()
      .evaluate((thread, touch) => {
        const row = thread.closest('[data-reactions]')
        const reaction = row?.querySelector<HTMLElement>('[data-reaction]')
        const add = row?.querySelector<HTMLElement>('[data-add-reaction]')
        if (!reaction || !add || !(thread instanceof HTMLElement))
          throw new Error('Missing message action')
        if (thread.offsetHeight !== reaction.offsetHeight)
          throw new Error('The reply count and reaction chips differ in height')
        if (touch && (thread.offsetHeight < 44 || thread.offsetWidth < 44))
          throw new Error('The reply count has a small tap target')
        const faces = [reaction, thread].map(button => button.querySelector('[data-reaction-face]'))
        if (faces.some(face => !face) || add.querySelector('[data-reaction-face]'))
          throw new Error('Reactions and replies should be framed, Add should be plain')
        const [emoji, reply] = faces.map(face => getComputedStyle(face!))
        if (emoji.borderRadius !== reply.borderRadius || reply.borderWidth !== '1px')
          throw new Error('The reply border does not match the emoji')
        const boxes = [reaction, add, thread].map(button => button.getBoundingClientRect())
        if (boxes.reduce((sum, b) => sum + b.width, 4) <= row!.clientWidth) {
          const middle = boxes.map(b => b.y + b.height / 2)
          if (Math.max(...middle) - Math.min(...middle) > 1)
            throw new Error('Reactions and replies do not share a center line')
        }
      }, isTouch(f))
    const rounded = await page
      .locator('[data-composer-box]:visible')
      .first()
      .evaluate(box => {
        const style = getComputedStyle(box)
        return [
          style.borderTopLeftRadius,
          style.borderTopRightRadius,
          style.borderBottomRightRadius,
          style.borderBottomLeftRadius,
        ].every(radius => parseFloat(radius) > 0)
      })
    // The vintage style draws the box square on purpose; every corner matches.
    if (!rounded && f.style !== 'vintage') throw new Error('The message box has a square corner')
    await page
      .getByText('Audit hello')
      .first()
      .evaluate((message, touch) => {
        let pane = message.parentElement
        while (pane && !['auto', 'scroll'].includes(getComputedStyle(pane).overflowY))
          pane = pane.parentElement
        if (!pane) throw new Error('The message has no scrolling pane')
        const width = getComputedStyle(pane, '::-webkit-scrollbar').width
        if (touch) {
          if (getComputedStyle(pane).scrollbarColor !== 'auto' || width !== 'auto')
            throw new Error('The touch message list overrides the native scrollbar')
        } else if (
          parseFloat(width) !== 8 ||
          !parseFloat(getComputedStyle(pane, '::-webkit-scrollbar-thumb').borderTopLeftRadius)
        ) {
          throw new Error('The desktop message list has lost its thin rounded scrollbar')
        }
      }, isTouch(f))
    if (!f.phone) {
      const sidebar = page.getByRole('button', { name: /^general\b/i }).first()
      const right = await sidebar.evaluate(row => {
        const pane = row.closest('.overflow-y-auto')
        if (!pane) throw new Error('The channel has no scrolling list')
        return pane.getBoundingClientRect().right
      })
      const divider = await page
        .getByRole('separator', { name: 'Resize channel list' })
        .boundingBox()
      if (!divider || divider.x < right)
        throw new Error('The resize handle covers the channel scrollbar')
    }
  },
  'notice-reaction': async (page, s, f) => {
    const friend = await friendInClub(s)
    await friend.leaveIfNew()
    await channel(page, s, f)
    const notice = page.locator('[data-system="join"]').last()
    const add = { name: 'Add reaction', exact: true }
    if (isTouch(f)) {
      await press(page, f, notice.locator('svg').first())
      await page.getByRole('menu').getByRole('button', add).tap()
    } else {
      await notice.getByRole('button', add).click()
    }
    await page.getByRole('dialog', add).locator('[data-cell]').first().waitFor()
  },
  'private-reply': async (page, s, f) => {
    await channel(page, s, f)
    const reply = page
      .locator('[data-message-list] [data-only-you]')
      .filter({ hasText: 'Hello there' })
      .last()
    await reply.scrollIntoViewIfNeeded()
    await reply.evaluate(el => {
      const box = (sel: string) => el.querySelector(sel)!.getBoundingClientRect()
      const source = box('[data-private-source]')
      const text = box('[data-private-text]')
      const footer = box('[data-private-footer]')
      const rail = getComputedStyle(el, '::before')
      if (el.closest('[data-mid]') || el.querySelector('[data-toolbar]'))
        throw new Error('A private reply exposes public message actions')
      if (
        text.top < source.bottom ||
        footer.top < text.bottom ||
        Math.abs(text.left - footer.left) > 1
      )
        throw new Error('Private reply source, body and footer are misaligned')
      if (parseFloat(rail.width) < 1 || rail.backgroundColor === 'rgba(0, 0, 0, 0)')
        throw new Error('Private reply highlight is missing')
    })
    await press(page, f, reply.locator('[data-private-text]'))
    const menu = page.getByRole('menu')
    await menu.getByRole('menuitem', { name: 'Dismiss', exact: true }).waitFor()
    await menu.getByRole('menuitem', { name: 'Copy text', exact: true }).waitFor()
    if ((await menu.getByRole('menuitem').count()) !== 2)
      throw new Error('Unexpected private reply actions')
    await page.keyboard.press('Escape')
    await menu.waitFor({ state: 'hidden' })
  },
  'unread-edges': async (page, s, f) => {
    const name = 'audit-edges'
    const servers = await api('GET', '/me', undefined, s.token)
    const club = servers.servers.some((v: { name: string }) => v.name === name)
      ? await api('GET', `/servers/${name}`, undefined, s.token)
      : await api('POST', '/servers', { name }, s.token)
    const general = club.channels.find((v: { name: string }) => v.name === 'general')
    const { token: sender } = await friendInClub({ ...s, club: name })
    const channels = new Map<string, number>(
      club.channels.map((v: { name: string; id: number }) => [v.name, v.id])
    )
    for (let i = 1; i <= 36; i++) {
      const label = 'edge-' + String(i).padStart(2, '0')
      if (!channels.has(label)) {
        const created = await api(
          'POST',
          `/servers/${name}/channels`,
          { name: label, kind: 'text' },
          s.token
        )
        channels.set(label, created.id)
      }
    }
    await api(
      'POST',
      '/read/batch',
      { scopes: ['edge-01', 'edge-36'].map(label => 'c' + channels.get(label)) },
      s.token
    )
    await page.goto(`${BASE}/s/${name}/${general.id}/`, { waitUntil: 'domcontentloaded' })
    await page.locator('textarea[data-composer]:visible').first().waitFor()
    if (f.phone) await openMenu(page)
    const row = (label: string) =>
      page
        .getByRole('button', { name: new RegExp('^' + label + '\\b') })
        .filter({ visible: true })
        .first()
    const first = row('edge-01')
    await first.waitFor()
    const edges = first.locator('xpath=ancestor::*[@data-unread-edges][1]')
    await first.evaluate(el => el.closest('.overflow-y-auto')?.scrollTo(0, 0))
    const url = page.url()
    for (const [label, direction, text, kind] of [
      ['edge-36', 'below', 'An unread channel message', 'messages'],
      ['edge-01', 'above', '@audit-owner an unread mention', 'mentions'],
    ]) {
      await api('POST', `/channels/${channels.get(label)}/messages`, { content: text }, sender)
      const pill = edges
        .getByRole('button', { name: `New ${kind} ${direction}`, exact: true })
        .filter({ visible: true })
      await pill.waitFor({ timeout: 12000 })
      const box = await pill.boundingBox()
      if (!box || (f.phone && Math.min(box.width, box.height) < 44))
        throw new Error('The unread edge control is too small')
      if (f.phone) await pill.tap()
      else await pill.press('Enter')
      await pill.waitFor({ state: 'hidden' })
      const shown = await row(label).evaluate(el => {
        const pane = el.closest('.overflow-y-auto')?.getBoundingClientRect()
        const bounds = el.getBoundingClientRect()
        return pane && bounds.top >= pane.top - 1 && bounds.bottom <= pane.bottom + 1
      })
      if (!shown || page.url() !== url)
        throw new Error('The unread edge did not reveal the channel in place')
      const target = kind === 'mentions' ? 'mention' : 'message'
      if ((await row(label).getAttribute('data-unread-target')) !== target)
        throw new Error('Revealing a channel changed its unread or mention state')
    }
  },
  'channel-tooltip': async (page, s, f) => {
    const long = 'Updates ' + '·'.repeat(82)
    const short = 'News'
    const detail = await api('GET', `/servers/${s.club}`, undefined, s.token)
    for (const name of [long, short]) {
      if (!detail.categories.some((c: { name: string }) => c.name === name))
        await api('POST', `/servers/${s.club}/categories`, { name }, s.token)
    }
    const info = 'Planting schedules and meeting notes.'
    const topicName = 'garden-notes'
    const withTopic =
      detail.channels.find((c: { name: string }) => c.name === topicName) ??
      (await api('POST', `/servers/${s.club}/channels`, { name: topicName, kind: 'text' }, s.token))
    if (withTopic.topic !== info)
      await api('PATCH', `/channels/${withTopic.id}`, { topic: info }, s.token)
    await channel(page, s, f)
    if (f.phone) await openMenu(page)
    const row = (name: string) =>
      page.getByRole('button', { name, exact: true }).filter({ visible: true }).first()
    const tip = page.getByRole('tooltip')
    const described = row(topicName)
    if (isTouch(f)) {
      await described.focus()
      await page.keyboard.press('Shift+Tab')
      await page.keyboard.press('Tab')
      await tip.getByText(info, { exact: true }).waitFor()
      await page.keyboard.press('Escape')
      await tip.filter({ hasText: info }).waitFor({ state: 'detached' })
      if (f.phone) {
        // Escape closes the drawer and returns keyboard focus to its trigger.
        await page.locator('[aria-label="Menu"]:focus').waitFor()
        await openMenu(page)
      }
    }
    // Hover cards open only where a fine pointer can hover.
    if (!isTouch(f)) {
      await described.hover()
      await tip.locator('strong').getByText(topicName, { exact: true }).waitFor()
      await tip.getByText(info, { exact: true }).waitFor()
      const card = await tip.boundingBox()
      const source = await described.boundingBox()
      if (!card || !source || card.x < source.x + source.width)
        throw new Error('The description covers other channel rows')
      const id = await tip.getAttribute('id')
      if (!id || !(await described.getAttribute('aria-describedby'))?.split(/\s+/).includes(id))
        throw new Error('The channel topic is missing from its accessible description')
      const inside = await tip.evaluate(el => {
        const box = el.getBoundingClientRect()
        return box.top >= 0 && box.bottom <= innerHeight && box.right <= innerWidth
      })
      if (!inside) throw new Error('The channel description extends outside the window')
      await page.keyboard.press('Escape')
      await tip.waitFor({ state: 'detached' })
      if ((await described.getAttribute('aria-describedby'))?.split(/\s+/).includes(id))
        throw new Error('A closed channel tooltip left a stale description')
    }
    await described.click()
    const preview = page
      .locator('main:visible header [data-topic]')
      .filter({ hasText: info })
      .first()
    if (isTouch(f)) {
      const fits = await preview.evaluate(el => {
        const box = el.getBoundingClientRect()
        const header = el.closest('header')!.getBoundingClientRect()
        return (
          box.height >= 44 &&
          box.width >= 44 &&
          box.top >= header.top &&
          box.bottom <= header.bottom
        )
      })
      if (!fits)
        throw new Error('The channel description needs a full touch target inside the header')
    }
    await preview.click()
    const full = page.getByRole('dialog').filter({ hasText: info }).filter({ visible: true }).last()
    await full.waitFor()
    await page.keyboard.press('Escape')
    await full.waitFor({ state: 'detached' })
    if (f.phone) await openMenu(page)

    if (isTouch(f)) {
      await press(page, f, row(long))
      const menu = page
        .getByRole('menu')
        .or(page.getByRole('dialog'))
        .filter({ visible: true })
        .first()
      await menu.getByText(long, { exact: true }).waitFor()
      if (await tip.count()) throw new Error('A tooltip covered the touch menu')
      return
    }
    const add = row('Create category')
    const before = await add.getAttribute('aria-describedby')
    await add.hover()
    await tip.filter({ hasText: /^Create category$/ }).waitFor()
    if (await add.getAttribute('title')) throw new Error('The control also has a native tooltip')
    if ((await add.getAttribute('aria-describedby')) !== before)
      throw new Error('A tooltip repeated the accessible name of its control')
    await row(short).hover()
    await settle(page, 500)
    if (await tip.count()) throw new Error('A category that fits still shows a tooltip')
    await row(long).hover()
    await tip.filter({ hasText: long }).waitFor()
    const trigger = await row(long).boundingBox()
    if (!trigger) throw new Error('Missing category row')
    // A rich card can grow over its trigger as a lookup finishes. Escape must still dismiss it.
    await tip.evaluate((el, { x, y }) => {
      el.style.left = x + 'px'
      el.style.top = y + 'px'
    }, trigger)
    await page.mouse.move(trigger.x + 12, trigger.y + 8)
    await page.keyboard.press('Escape')
    await tip.waitFor({ state: 'detached' })
    await settle(page, 450)
    if (await tip.count()) throw new Error('Escape reopened the tooltip under the cursor')
    await row(long).focus()
    await page.keyboard.press('Shift+Tab')
    await page.keyboard.press('Tab')
    await tip.filter({ hasText: long }).waitFor()
  },
  drawer: async (page, s, f) => {
    if (!f.phone) return 'skip'
    await channel(page, s, f)
    for (const [button, label] of [
      ['Menu', 'Navigation'],
      ['Members', 'Members'],
    ]) {
      const trigger = page
        .getByRole('button', { name: button, exact: true })
        .filter({ visible: true })
        .first()
      await trigger.click()
      const panel = page.getByRole('dialog', { name: label, exact: true })
      await panel.waitFor()
      await page.keyboard.press('Shift+Tab')
      const close = panel.getByRole('button', { name: 'Close', exact: true }).last()
      if (!(await close.evaluate(el => el === document.activeElement)))
        throw new Error(`${label} did not wrap focus backwards`)
      await page.keyboard.press('Tab')
      if (!(await panel.evaluate(el => el.contains(document.activeElement))))
        throw new Error(`Tab escaped the ${label} drawer`)
      await page.keyboard.press('Escape')
      await panel.waitFor({ state: 'detached' })
      if (!(await trigger.evaluate(el => el === document.activeElement)))
        throw new Error(`${label} did not return focus to its button`)
      await page.getByRole('tooltip').waitFor({ state: 'hidden' })
    }
    await openMenu(page)
  },
  'drawer-swipe': async (page, s, f) => {
    if (!f.phone) return 'skip'
    await channel(page, s, f)
    const y = f.height / 2
    const leftStart = Math.round(f.width * 0.25)
    const leftEnd = Math.round(f.width * 0.88)
    const rightStart = Math.round(f.width * 0.75)
    const rightEnd = Math.round(f.width * 0.12)
    for (const [x, endX, label] of [
      [leftStart, leftEnd, 'Navigation'],
      [rightStart, rightEnd, 'Members'],
    ] as const) {
      const panel = page.locator('[data-drawer-panel]')
      await swipe(page, x, endX, y, async () => {
        await panel.waitFor({ state: 'attached', timeout: 3000 })
        const box = await panel.boundingBox()
        if (!box) throw new Error(`The ${label} drawer did not follow the swipe`)
        const visible = Math.min(box.x + box.width, f.width) - Math.max(box.x, 0)
        if (Math.abs(visible - Math.abs(endX - x) / 2) > 3)
          throw new Error(`The ${label} drawer exposed ${visible}px halfway through the swipe`)
      })
      await page.getByRole('dialog', { name: label, exact: true }).waitFor()
      await swipe(page, endX, x, y)
      await panel.waitFor({ state: 'detached' })
    }
    const code = 'wide_code_line_'.repeat(16)
    const msg = await api(
      'POST',
      `/channels/${s.general}/messages`,
      { content: ['```', code, '```'].join('\n') },
      s.token
    )
    try {
      const block = page.locator('pre').filter({ hasText: code }).last()
      await block.scrollIntoViewIfNeeded()
      // Check the temporary message before deleting it. Copy shares the
      // header with the language label and must not take taps on the code.
      const fits = await block.evaluate(pre => {
        const copy = pre.closest('[data-code-block]')?.querySelector('button')
        if (!copy?.parentElement) return false
        const button = copy.getBoundingClientRect()
        const header = copy.parentElement.getBoundingClientRect()
        return (
          button.width >= 44 &&
          button.height >= 44 &&
          button.top >= header.top &&
          button.bottom <= header.bottom &&
          button.bottom <= pre.getBoundingClientRect().top
        )
      })
      if (!fits) throw new Error('Copy code must fit inside its header with a full touch target')
      const bounds = await block.boundingBox()
      if (!bounds) throw new Error('The code block did not render')
      const line = bounds.y + bounds.height / 2
      await swipe(page, bounds.x + bounds.width * 0.8, bounds.x + bounds.width * 0.2, line)
      await page.waitForFunction(
        () => Array.from(document.querySelectorAll('pre')).some(el => el.scrollLeft > 0),
        undefined,
        { timeout: 3000 }
      )
      if (await page.locator('[data-drawer-panel]').count())
        throw new Error('Swiping code opened a drawer')
    } finally {
      await api('DELETE', `/messages/${msg.id}`, undefined, s.token)
    }
    await page
      .getByText('Audit hello', { exact: true })
      .first()
      .evaluate(el => {
        const range = document.createRange()
        range.selectNodeContents(el)
        const selected = document.getSelection()
        selected?.removeAllRanges()
        selected?.addRange(range)
      })
    await swipe(page, leftStart, leftEnd, y)
    if (await page.locator('[data-drawer-panel]').count())
      throw new Error('A drawer took the gesture while text was selected')
  },
  'phone-navigation': async (page, s, f) => {
    await channel(page, s, f)
    const nav = page.getByRole('navigation', { name: 'Phone navigation' })
    if (!f.phone) {
      if (await nav.count()) throw new Error('Phone navigation was visible on desktop')
      return 'skip'
    }
    await nav.waitFor({ timeout: 3000 })
    const tab = (name: string, selected?: boolean) =>
      nav.getByRole('tab', { name: new RegExp(`\\b${name}$`), selected })
    const selected = (name: string) => tab(name, true).waitFor()
    const editor = page.locator('[data-composer]:visible').first()
    const checkTabs = (bottom: number) =>
      nav.evaluate(
        (bar, { bottom, zoom }) => {
          const panel = bar.getBoundingClientRect()
          const top = panel.top + parseFloat(getComputedStyle(bar).borderTopWidth)
          const end = panel.bottom - bottom
          if (zoom === 1 && end - top > 44.5)
            throw new Error(
              `Phone navigation is ${end - top}px high without the divider or safe area`
            )
          const tabs = Array.from(bar.querySelectorAll('[role="tab"]'))
          if (tabs.filter(t => t.getAttribute('aria-selected') === 'true').length !== 1)
            throw new Error('Phone navigation must have one selected tab')
          const cells = tabs.map(t => t.getBoundingClientRect())
          const center = (r: DOMRect) => (r.left + r.right) / 2
          const overlaps = (a: DOMRect, b: DOMRect) =>
            a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
          for (const [i, t] of tabs.entries()) {
            const cell = cells[i]
            if (Math.abs(cell.width - cells[0].width) > 1 || (i && overlaps(cell, cells[i - 1])))
              throw new Error('Phone tabs differ in width or overlap')
            if (i) {
              const rule = getComputedStyle(t, '::before')
              if (
                Math.abs(cells[i - 1].right - cell.left) > 0.5 ||
                rule.borderInlineStartWidth !== '1px' ||
                rule.borderInlineStartColor !== getComputedStyle(bar).borderTopColor ||
                Math.abs(parseFloat(rule.height) - cell.height) > 0.5
              )
                throw new Error('Adjacent phone tabs need one full-height divider')
            }
            if (t.getAttribute('aria-selected') === 'true') {
              const style = getComputedStyle(t)
              if (style.borderRadius !== '0px')
                throw new Error('The selected tab leaves gaps in the corners')
              const inset = style.backgroundClip === 'padding-box'
              const start = cell.top + (inset ? parseFloat(style.borderTopWidth) : 0)
              const stop = cell.bottom - (inset ? parseFloat(style.borderBottomWidth) : 0)
              if (Math.abs(start - top) > 0.5 || Math.abs(stop - end) > 0.5)
                throw new Error('The selected tab highlight leaves space above or below it')
            }
            const icon = t.querySelector('svg')!.getBoundingClientRect()
            const label = [...t.querySelectorAll('span')]
              .find(el => !el.childElementCount && !el.closest('[data-ping-badge]'))
              ?.getBoundingClientRect()
            const visible = label && label.height > 1 ? label : null
            if (!visible && zoom === 1) throw new Error(`Missing phone tab label on ${t.id}`)
            if (visible && (visible.top < icon.bottom || visible.top - icon.bottom >= 3))
              throw new Error(`Phone tab icon and label overlap or sit too far apart on ${t.id}`)
            const middle = (icon.top + (visible ?? icon).bottom) / 2
            if (
              Math.abs(center(icon) - center(cell)) > 1 ||
              (visible && Math.abs(center(visible) - center(cell)) > 1) ||
              Math.abs(middle - (cell.top + cell.bottom) / 2) > 1
            )
              throw new Error(`Phone tab content is off center on ${t.id}`)
            const badge = t.querySelector('[data-ping-badge]')?.getBoundingClientRect()
            if (
              badge &&
              (badge.left < cell.left ||
                badge.right > cell.right ||
                badge.top < cell.top ||
                badge.bottom > cell.bottom ||
                overlaps(badge, icon) ||
                (visible && overlaps(badge, visible)))
            )
              throw new Error(`Phone tab badge clips or obscures content on ${t.id}`)
          }
        },
        { bottom, zoom: f.zoom ?? 1 }
      )
    const dm = await api('POST', '/dms', { username: 'audit-owner' }, s.friend)
    const message = await api(
      'POST',
      `/dms/${dm.id}/messages`,
      { content: '@audit-owner phone badge' },
      s.friend
    )
    try {
      await nav.getByRole('tab', { name: /Inbox/ }).locator('[data-ping-badge]').waitFor()
      await checkTabs(0)
    } finally {
      await api('DELETE', `/messages/${message.id}`, undefined, s.friend)
    }
    const device = await page.context().newCDPSession(page)
    try {
      await device.send('Emulation.setSafeAreaInsetsOverride', { insets: { bottom: 34 } })
      const home = await tab('Home').boundingBox()
      if (!home || home.y + home.height > f.height - 34)
        throw new Error('A phone tab overlaps the home indicator')
      await checkTabs(34)
      const margin = await editor.evaluate(
        el => getComputedStyle(el.closest('[data-app-dock]')!).marginBottom
      )
      if (parseFloat(margin) >= 34)
        throw new Error('The composer counted the bottom safe area twice')
    } finally {
      await device.send('Emulation.setSafeAreaInsetsOverride', { insets: {} })
      await device.detach()
    }
    await editor.fill('Unsent navigation draft')
    await nav.waitFor({ state: 'hidden' })
    await press(page, f, page.getByText('Audit hello', { exact: true }).first())
    await page.getByRole('menuitem', { name: 'Reply', exact: true }).click()
    await nav.waitFor({ state: 'hidden' })
    await page.getByRole('button', { name: 'Cancel reply' }).tap()
    await page.locator('[data-composer-bar]').waitFor({ state: 'detached' })
    if (!(await editor.evaluate(el => el === document.activeElement)))
      throw new Error('Tapping Cancel reply moved focus out of the draft')
    await editor.blur()
    await nav.waitFor()
    if (await nav.getByRole('button', { name: 'Call' }).count())
      throw new Error('Call was offered before joining a call')
    const url = page.url()
    for (const button of await nav.getByRole('tab').all()) {
      const box = await button.boundingBox()
      if (!box || box.width < 44 || box.height < 44)
        throw new Error('A phone tab was smaller than 44px')
    }
    await tab('Inbox').click()
    await selected('Inbox')
    await checkTabs(0)
    await page.getByRole('tablist', { name: 'Inbox', exact: true }).waitFor()
    await page.keyboard.press('ArrowRight')
    await selected('You')
    await checkTabs(0)
    await page.getByRole('heading', { name: 'You' }).waitFor()
    await page.getByRole('button', { name: 'Your profile' }).click()
    await page.getByRole('dialog').waitFor()
    await page.keyboard.press('Escape')
    await page.getByRole('button', { name: 'Accounts', exact: true }).click()
    await page.getByRole('dialog', { name: 'Switch account' }).waitFor()
    await page.keyboard.press('Escape')
    await page.getByRole('button', { name: 'Settings', exact: true }).click()
    await page.getByRole('dialog', { name: 'Settings' }).waitFor()
    await page.keyboard.press('Escape')
    if (page.url() !== url) throw new Error('Opening a phone page changed the channel address')
    await page.goBack()
    await selected('Inbox')
    await page.goForward()
    await selected('You')
    await tab('Home').click()
    await selected('Home')
    await editor.waitFor()
    if ((await editor.inputValue()) !== 'Unsent navigation draft')
      throw new Error('Home did not restore the channel draft')
    await editor.fill('')
    await editor.blur()
    await page.goBack()
    await selected('You')
    await page.reload({ waitUntil: 'domcontentloaded' })
    await selected('You')
    await tab('Home').click()
    await page.getByText('Audit hello', { exact: true }).first().waitFor()
  },
  'phone-message-tap': async (page, s, f) => {
    if (!f.phone) return 'skip'
    await channel(page, s, f)
    const { id } = await api(
      'POST',
      `/channels/${s.general}/messages`,
      { content: 'Phone tap check', embeds: [{ title: 'Remove this card' }] },
      s.token
    )
    try {
      const nav = page.getByRole('navigation', { name: 'Phone navigation' })
      const card = page.locator(`[data-row][data-mid="${id}"] [data-rich-embed]`)
      const remove = card.getByRole('button', { name: 'Remove embed 1' })
      await remove.waitFor()
      await page.locator('[data-composer]:visible').first().focus()
      await nav.waitFor({ state: 'hidden' })
      await remove.scrollIntoViewIfNeeded()
      const box = await remove.boundingBox()
      if (!box) throw new Error('The remove button has no touch target')
      await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2)
      await page.mouse.down()
      try {
        if (!(await remove.evaluate(el => document.activeElement === el)))
          throw new Error('Pressing the message button did not give it focus')
        if (await nav.isVisible())
          throw new Error('Phone navigation moved the message during a press')
      } finally {
        await page.mouse.up()
      }
      await card.waitFor({ state: 'detached' })
      await nav.waitFor()
    } finally {
      await api('DELETE', `/messages/${id}`, undefined, s.token)
    }
  },
  'phone-inbox-jump': async (page, s, f) => {
    if (!f.phone) return 'skip'
    await channel(page, s, f)
    const nav = page.getByRole('navigation', { name: 'Phone navigation' })
    const friend = s.friend
    const dm = await api('POST', '/dms', { username: 'audit-owner' }, friend)
    const body = `@audit-owner phone inbox ${f.theme}`
    const msg = await api('POST', `/dms/${dm.id}/messages`, { content: body }, friend)
    // Let Back restore Inbox before the DM fetch completes. A late jump used
    // to push Home over the restored page and discard the Forward entry.
    const around = (url: URL) =>
      url.pathname.endsWith(`/dms/${dm.id}/messages`) &&
      url.searchParams.get('around') === String(msg.id)
    const release = Promise.withResolvers<void>()
    try {
      const inbox = nav.getByRole('tab', { name: /Inbox/ })
      const selected = nav.getByRole('tab', { name: /Inbox/, selected: true })
      await inbox.locator('[data-ping-badge]').waitFor()
      await inbox.click()
      await page.route(around, async route => {
        await release.promise
        await route.continue()
      })
      const [request] = await Promise.all([
        page.waitForRequest(request => around(new URL(request.url()))),
        page.locator('[data-inbox-item]').filter({ hasText: body }).first().click(),
      ])
      const destination = (url: URL) => url.pathname.endsWith(`/dm/${dm.id}/`)
      await page.waitForURL(destination)
      await nav.getByRole('tab', { name: 'Home', selected: true }).waitFor()
      await page.goBack()
      await selected.waitFor()
      release.resolve()
      const response = await request.response()
      if (!response?.ok() || (await response.finished())) throw new Error('The DM failed to load')
      await settle(page)
      if (!(await selected.isVisible())) throw new Error('The late DM jump closed Inbox')
      await page.goForward()
      await page.waitForURL(destination)
      await page.locator(`[data-message-list] [data-mid="${msg.id}"]:visible`).first().waitFor()
      await page.goBack()
      await selected.waitFor()
      await nav.getByRole('tab', { name: 'Home', exact: true }).click()
      await page.locator('main:visible [data-channel-summary]').first().waitFor()
      await page.getByText('Audit hello').first().waitFor()
      await settle(page)
      if (f.zoom) {
        const header = page.locator('main:visible [data-pane-header]').first()
        const separate = await header.evaluate(el => {
          const topic = el.querySelector('[data-topic]')
          const actions = el.querySelector('[data-pane-actions]')
          return (
            !!topic &&
            !!actions &&
            actions.getBoundingClientRect().top > topic.getBoundingClientRect().bottom
          )
        })
        if (!separate) throw new Error('The wrapped action row touches the channel topic')
      }
    } finally {
      release.resolve()
      await page.unroute(around)
      await api('DELETE', `/messages/${msg.id}`, undefined, friend)
    }
  },
  'composer-status': async (page, s, f) => {
    const friend = await friendInClub(s)
    const ctx = await context(browser, f)
    const ch = await api(
      'POST',
      `/servers/${s.club}/channels`,
      { name: 'slow-chat', kind: 'text' },
      s.token
    )
    const url = `${BASE}/s/${s.club}/${ch.id}/`
    try {
      await api('PATCH', `/channels/${ch.id}`, { slowmode_seconds: 30 }, s.token)
      const other = await signIn(ctx, 'audit-friend')
      await Promise.all([page.goto(url), other.goto(url)])
      const status = page.locator('[data-composer-status]:visible').first()
      const member = other.locator('[data-composer-status]:visible').first()
      await status.getByText("Slow mode is on (you're exempt)", { exact: true }).waitFor()
      await member.getByText('Slow mode is on', { exact: true }).waitFor()
      const height = await status.evaluate(el => el.getBoundingClientRect().height)
      const editor = other.locator('textarea[data-composer]:visible').first()
      const message = `Message from ${f.name}`
      await editor.fill(message)
      await status.locator('[data-typing]').filter({ hasText: 'audit-friend' }).waitFor()
      if ((await status.evaluate(el => el.getBoundingClientRect().height)) !== height)
        throw new Error('Typing changed the height of the composer status row')
      await editor.press('Enter')
      await member.locator('[data-slow-left]').waitFor()
      if (
        !(await member.getByRole('timer').evaluate(el => {
          const box = el.getBoundingClientRect()
          return el.scrollWidth <= el.clientWidth + 1 && box.left >= 0 && box.right <= innerWidth
        }))
      )
        throw new Error('The remaining slow-mode time is cut off')
      await page.getByText(message, { exact: true }).waitFor()
      await other.reload()
      await member.locator('[data-slow-left]').waitFor()
      await editor.fill('Saved for later')
      await editor.press('Enter')
      if ((await editor.inputValue()) !== 'Saved for later')
        throw new Error('Cooldown discarded the draft')
      if (
        (await other
          .locator('[data-send-button]:visible')
          .first()
          .getAttribute('aria-disabled')) !== 'true'
      )
        throw new Error('The cooldown left Send available')
      const messages = await api('GET', `/channels/${ch.id}/messages`, undefined, s.token)
      if (
        messages.filter(
          (m: { author: { username: string } }) => m.author.username === 'audit-friend'
        ).length !== 1
      )
        throw new Error('A second message was sent during slow mode')
    } finally {
      await ctx.close()
      await api('DELETE', `/channels/${ch.id}`, undefined, s.token)
      await friend.leaveIfNew()
      await channel(page, s, f)
    }
  },
  'channel-typing': async (page, s, f) => {
    const friend = await friendInClub(s)
    const ctx = await context(browser, f)
    try {
      const other = await signIn(ctx, 'audit-friend')
      await channel(other, s, f)
      const editor = other.locator('textarea[data-composer]:visible').first()
      const modes = page.getByRole('radiogroup', { name: 'Typing in the channel list' })
      for (const mode of ['Dots', 'Avatars', 'Off']) {
        await editor.fill('')
        await settings('display')(page, s, f)
        await modes.getByRole('radio', { name: mode, exact: true }).click()
        await channel(page, s, f)
        if (f.phone) await openMenu(page)
        const row = page
          .getByRole('button', { name: /^general\b/i })
          .filter({ has: page.locator('[data-tip-text]') })
        await row.waitFor()
        await editor.fill(`An unsent ${mode} draft`)
        await page
          .locator('[data-typing]')
          .filter({ hasText: 'audit-friend' })
          .waitFor({ state: 'attached' })
        const indicator = row.getByRole('img', { name: 'audit-friend is typing', exact: true })
        if (mode === 'Off') {
          if (await indicator.count())
            throw new Error('The channel row shows typing with its indicator off')
        } else {
          await indicator.waitFor()
          if (((await indicator.getAttribute('data-typing-dots')) !== null) !== (mode === 'Dots'))
            throw new Error(`The channel row did not show ${mode}`)
          if (mode === 'Avatars') await indicator.locator('img, svg').first().waitFor()
        }
      }
      await settings('display')(page, s, f)
      await modes.getByRole('radio', { name: 'Dots' }).click()
      await channel(page, s, f)
    } finally {
      await ctx.close()
      await friend.leaveIfNew()
    }
  },
  'muted-channel': async (page, s, f) => {
    const friend = await friendInClub(s)
    const muted = await api(
      'POST',
      `/servers/${s.club}/channels`,
      { name: 'quiet-room', kind: 'text' },
      s.token
    )
    const row = page.getByRole('button', { name: /^quiet-room\b/i })
    const marker = row.locator('[title="Unread"]')
    const openList = async () => {
      await channel(page, s, f)
      if (f.phone) await openMenu(page)
      await row.waitFor()
    }
    const preference = page.getByRole('switch', {
      name: 'Show unread on muted channels, faded',
      exact: true,
    })
    try {
      await openList()
      await press(page, f, row)
      await page.getByRole('menuitem', { name: 'Mute Channel', exact: true }).click()
      await page.getByText('Until I turn it back on', { exact: true }).click()
      await row.getByRole('img', { name: /muted/i }).waitFor()
      await api(
        'POST',
        `/channels/${muted.id}/messages`,
        { content: 'An unread message' },
        friend.token
      )
      await marker.waitFor()
      if (await row.evaluate(el => !el.classList.contains('app-muted')))
        throw new Error('Muted unread channel is not faded')
      await settings('display')(page, s, f)
      await preference.click()
      await openList()
      await marker.waitFor({ state: 'detached' })
      await settings('display')(page, s, f)
      if (await preference.isChecked())
        throw new Error('Muted unread display choice was lost on reload')
      await preference.click()
      await openList()
      await marker.waitFor()
      if (await row.getAttribute('data-unread-target'))
        throw new Error('A faded unread marker on a muted channel counts toward the edge button')
      await channel(page, s, f)
    } finally {
      await api('DELETE', `/channels/${muted.id}`, undefined, s.token)
      await friend.leaveIfNew()
    }
  },
  'voice-capacity': async (page, s, f) => {
    const member = await friendInClub(s)
    const ctx = await context(browser, f)
    const voice = await api(
      'POST',
      `/servers/${s.club}/channels`,
      { name: 'Watch room', kind: 'voice', user_limit: 1 },
      s.token
    )
    try {
      if (voice.user_limit !== 1) throw new Error('The channel did not save its participant limit')
      await ctx.grantPermissions(['microphone'], { origin: BASE })
      await page.context().grantPermissions(['microphone'], { origin: BASE })
      const other = await signIn(ctx, 'audit-friend')
      await channel(other, s, f)
      await channel(page, s, f)
      if (f.phone) {
        await openMenu(page)
        await openMenu(other)
      }
      const empty = { name: 'Join voice channel Watch room, 0 of 1 connected', exact: true }
      await other.getByRole('button', empty).waitFor()
      await page.getByRole('button', empty).click()
      const full = other.getByRole('button', {
        name: 'Join voice channel Watch room, 1 of 1 connected. This channel is full',
        exact: true,
      })
      await full.waitFor()
      if ((await full.getAttribute('aria-disabled')) !== 'true')
        throw new Error('A member can join a full channel')
      const { layout, frame } = await measure(other)
      const issues = layoutIssues(layout, frame)
      if (issues.length) throw new Error(issues.map(describeIssue).join('\n'))
      await api('PATCH', `/channels/${voice.id}`, { user_limit: 2 }, s.token)
      const available = other.getByRole('button', {
        name: 'Join voice channel Watch room, 1 of 2 connected',
        exact: true,
      })
      await available.click()
      await other.waitForURL(url => url.pathname.endsWith(`/${voice.id}/`))
    } finally {
      await ctx.close()
      try {
        await channel(page, s, f)
      } finally {
        await api('DELETE', `/channels/${voice.id}`, undefined, s.token)
        await member.leaveIfNew()
      }
    }
  },
  'folded-voice': async (page, s, f) => {
    const friend = await friendInClub(s)
    const guest = await context(browser, f)
    const category = await api(
      'POST',
      `/servers/${s.club}/categories`,
      { name: 'Voice deck' },
      s.token
    )
    let voice: { id: number; name: string } | undefined
    try {
      voice = await api(
        'POST',
        `/servers/${s.club}/channels`,
        { name: 'Wardroom', kind: 'voice', category_id: category.id },
        s.token
      )
      if (!voice) throw new Error('Missing voice channel')
      await guest.grantPermissions(['microphone'], { origin: BASE })
      const member = await signIn(guest, 'audit-friend')
      await channel(member, s, f)
      if (f.phone) await openMenu(member)
      await member
        .getByRole('button', { name: `Join voice channel ${voice.name}`, exact: true })
        .click()
      await channel(page, s, f)
      if (f.phone) await openMenu(page)
      const categoryRow = page.getByRole('button', { name: category.name, exact: true })
      await page
        .getByRole('button', { name: `Join voice channel ${voice.name}, 1 connected`, exact: true })
        .waitFor()
      const label = 'audit-friend in voice'
      const people = page.getByRole('img', { name: label, exact: true })
      if (await people.count()) throw new Error('Open category repeats its voice roster')
      await categoryRow.click()
      await people.waitFor({ timeout: 6000 })
      const folded = page.getByRole('button', { name: new RegExp(category.name), expanded: false })
      const [row, stack] = await Promise.all([folded.boundingBox(), people.boundingBox()])
      if (
        !row ||
        !stack ||
        stack.x < row.x ||
        stack.x + stack.width > row.x + row.width ||
        (await people.getAttribute('data-tooltip')) !== label
      )
        throw new Error('Folded voice pictures or tooltip outside their category')
      await folded.click()
      await people.waitFor({ state: 'detached' })
      const voiceRow = page.locator('[data-drag-box]').filter({
        has: page.getByRole('button', {
          name: 'Join voice channel Wardroom, 1 connected',
          exact: true,
        }),
      })
      await voiceRow.getByText('audit-friend', { exact: true }).first().click()
      const activity = page.getByRole('button', { name: 'Join Wardroom', exact: true })
      await activity.getByRole('img', { name: label }).waitFor()
      await page.context().grantPermissions(['microphone'], { origin: BASE })
      await activity.click()
      await page.waitForURL(url => url.pathname.endsWith(`/${voice!.id}/`))
      if (f.phone) {
        await page
          .getByRole('navigation', { name: 'Phone navigation' })
          .getByRole('button', {
            name: 'Call',
            exact: true,
          })
          .click()
        await page
          .getByRole('dialog', { name: 'Voice channel' })
          .getByRole('button', {
            name: 'Leave voice',
            exact: true,
          })
          .click()
      } else await page.getByRole('button', { name: 'Disconnect', exact: true }).first().click()
      await channel(page, s, f)
    } finally {
      await guest.close()
      if (voice) await api('DELETE', `/channels/${voice.id}`, undefined, s.token)
      await api('DELETE', `/categories/${category.id}`, undefined, s.token)
      await friend.leaveIfNew()
    }
  },
  'phone-call': async (page, s, f) => {
    if (!f.phone) return 'skip'
    await page.context().grantPermissions(['microphone'], { origin: BASE })
    const voice = await api(
      'POST',
      `/servers/${s.club}/channels`,
      { name: `phone-voice-${f.theme}`, kind: 'voice' },
      s.token
    )
    try {
      await channel(page, s, f)
      await openMenu(page)
      await page
        .getByRole('button', { name: `Join voice channel ${voice.name}`, exact: true })
        .click()
      const nav = page.getByRole('navigation', { name: 'Phone navigation' })
      await nav.getByRole('tab', { name: 'You', exact: true }).click()
      const call = nav.getByRole('button', { name: 'Call', exact: true })
      await call.click()
      const dialog = page.getByRole('dialog', { name: 'Voice channel', exact: true })
      await dialog.getByRole('button', { name: 'Leave voice' }).click({ timeout: 5000 })
      await call.waitFor({ state: 'detached' })
      await nav.getByRole('tab', { name: 'You', selected: true }).waitFor()
      await channel(page, s, f)
    } finally {
      await api('DELETE', `/channels/${voice.id}`, undefined, s.token)
    }
  },
  settings: settings(),
  ...Object.fromEntries(
    ['general', 'notifications', 'privacy', 'palette', 'command_log', 'sync', 'p2p'].map(
      section => [`settings-${section}`, settings(section)]
    )
  ),
  inbox: async (page, s, f) => {
    await channel(page, s, f)
    await page.locator('[data-inbox-button]:visible').first().click()
    await settle(page, 1000)
  },
  'inbox-reminders': async (page, s, f) => {
    await channel(page, s, f)
    await page.locator('[data-inbox-button]:visible').first().click()
    await page.getByRole('tab', { name: 'Reminders' }).click()
    await page.locator('[data-reminder-row]:visible').first().waitFor({ timeout: 15000 })
    await settle(page)
  },
  'join-banner': gate(false),
  'join-steps': gate(true),
  switcher: async page => {
    await page.goto(`${BASE}/`, { waitUntil: 'domcontentloaded' })
    await settle(page, 1500)
    await openMenu(page)
    await openAccountMenu(page)
    await settle(page)
    await settlePanels(page)
    const active = page.locator('[data-account-row][aria-current="true"]').first()
    if (
      !(await active.evaluate(el => {
        const box = el.getBoundingClientRect()
        return el.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))
      }))
    )
      throw new Error('The switcher controls cover the current account')
  },
  palette: async (page, s, f) => {
    await channel(page, s, f)
    await openMenu(page)
    await page.locator('[data-palette-button]:visible').first().click()
    await settle(page)
  },
  'context-menu': async (page, s, f) => {
    await channel(page, s, f)
    await press(page, f, page.getByText('Audit hello').first())
  },
  reactions: async (page, s, f) => {
    await channel(page, s, f)
    await press(page, f, page.locator('[data-reaction]:visible').first())
  },
  emoji: async (page, s, f) => {
    await channel(page, s, f)
    const picker = page.locator('[data-expression-picker]:visible').first()
    if (await picker.isVisible()) {
      const gifs = (await picker.getAttribute('data-expression-picker')) === 'gifs'
      await picker.click()
      if (gifs) await page.getByRole('tab', { name: 'Emoji', exact: true }).click()
    } else {
      await page.locator('[data-more-actions]:visible').first().click()
      await page
        .getByRole('dialog', { name: 'Add to message' })
        .getByRole('button', { name: 'Emoji', exact: true })
        .click()
    }
    await settle(page, 1000)
  },
  topic: async (page, s, f) => {
    await channel(page, s, f)
    await page
      .locator('button[aria-haspopup="dialog"]:has-text("Audit topic line"):visible')
      .first()
      .click()
    await settle(page)
  },
  poll: async (page, s, f) => {
    await channel(page, s, f)
    const poll = page.getByRole('button', { name: 'Create poll', exact: true }).first()
    if (!(await poll.isVisible())) await page.locator('[data-more-actions]:visible').first().click()
    await poll.click()
    await page.getByRole('dialog').last().waitFor({ timeout: 15000 })
    await settle(page)
  },
  'server-settings': serverSettings(),
  ...Object.fromEntries(
    ['onboarding', 'automations', 'tickets'].map(section => [
      `server-${section}`,
      serverSettings(section),
    ])
  ),
  'automation-builder': async (page, s, f) => {
    await serverSettings('automations')(page, s, f)
    const section = page.locator('[data-automations-section]:visible').first()
    await section.getByRole('button', { name: 'New', exact: true }).click()
    await page.locator('[data-automation-builder]:visible').first().waitFor({ timeout: 15000 })
    await settle(page)
  },
  'automation-presets': async (page, s, f) => {
    await serverSettings('automations')(page, s, f)
    const section = page.locator('[data-automations-section]:visible').first()
    await section.getByRole('button', { name: 'Presets' }).click()
    await page.locator('[data-automation-presets]:visible').first().waitFor({ timeout: 15000 })
    await settle(page)
  },
  'automation-giveaway': presetBuilder('giveaway'),
  'automation-staff-safety': presetBuilder('staff_safety'),
  'add-server': async (page, s, f) => {
    await channel(page, s, f)
    await openMenu(page)
    await page
      .getByRole('button', { name: 'Add a server', exact: true })
      .filter({ visible: true })
      .first()
      .click()
    await page.getByRole('dialog').last().waitFor({ timeout: 15000 })
    await settle(page)
  },
  invite: async (page, s) => {
    await page.goto(`${BASE}/invite/${s.club}/`, { waitUntil: 'domcontentloaded' })
    await settle(page, 2500)
  },
  admin: admin(),
  'admin-server-detail': async (page, s, f) => {
    await admin(`servers/${s.club}/`)(page, s, f)
    await page.locator('[data-roles-section]').waitFor()
  },
  ...Object.fromEntries(
    ['features', 'branding', 'users', 'servers', 'audit', 'config', 'danger', 'encryption'].map(
      section => [`admin-${section}`, admin(`${section}/`)]
    )
  ),
  'p2p-transfer': async page => {
    const options = await transferOptions(page)
    for (const name of [
      /^Move between devices/,
      /^Sync config/,
      /^Import P2P file/,
      /^Use P2P phrase/,
      /^Site backups/,
    ])
      await options.getByRole('button', { name }).waitFor()
    if (await options.getByRole('button', { name: /^(Export P2P file|Show P2P phrase)/ }).count())
      throw Error('Export offered without an identity')
  },
  'p2p-phrase': async page => {
    const options = await transferOptions(page)
    await options.getByRole('button', { name: /^Use P2P phrase/ }).click()
    await options.getByRole('button', { name: 'I trust this app' }).click()
    await options.getByLabel('Word 24', { exact: true }).waitFor()
  },
  'p2p-file': async page => {
    const options = await transferOptions(page)
    await options.getByRole('button', { name: /^Import P2P file/ }).click()
    await options.getByLabel('Config string to import').waitFor()
  },
  'p2p-backups': async page => {
    const options = await transferOptions(page)
    await options.getByRole('button', { name: /^Site backups/ }).click()
    const picker = page.getByRole('dialog', { name: 'P2P backups' })
    await picker.getByText(/No backups yet/).waitFor()
    if (await picker.getByRole('button', { name: 'Back up this identity' }).count())
      throw Error('Backup offered without an identity')
  },
  'p2p-contacts': async page => {
    await page.goto(`${BASE}/`, { waitUntil: 'domcontentloaded' })
    await page.locator('[data-p2p-home]').getByRole('button', { name: 'Open', exact: true }).click()
    await page.getByRole('heading', { name: 'Peer-to-peer contacts' }).waitFor()
    const setup = page.getByRole('group', { name: 'Set up P2P' })
    await setup.getByRole('button', { name: 'Turn on P2P' }).waitFor()
    await setup.getByRole('button', { name: 'Transfer P2P' }).waitFor()
  },
}

// A viewport-fixed layer escapes a scrolling pane; a transform makes the same pane contain it.
async function checkFixedClipping(browser: Awaited<ReturnType<typeof chromium.launch>>) {
  const page = await browser.newPage({ viewport: { width: 240, height: 180 } })
  try {
    await page.setContent(`
      <div id="pane" style="height:80px;overflow:hidden">
        <div id="layer" style="position:fixed;inset:0 auto auto 0;width:150px;height:140px"></div>
      </div>`)
    for (const contained of [false, true]) {
      const hittable = await page.evaluate(contained => {
        document.getElementById('pane')!.style.transform = contained ? 'translateX(0)' : 'none'
        return document.elementFromPoint(20, 100)?.id === 'layer'
      }, contained)
      const { layout, frame } = await measure(page)
      const clipped = layoutIssues(layout, frame).some(issue => issue.kind === 'clipped')
      if (clipped !== contained || hittable === contained)
        throw new Error('The measured clipping of a fixed layer disagrees with its visible bounds')
    }
  } finally {
    await page.close()
  }
}

async function context(browser: Awaited<ReturnType<typeof chromium.launch>>, f: Frame) {
  const touch = isTouch(f)
  const ctx = await browser.newContext({
    viewport: { width: f.width, height: f.height },
    hasTouch: touch,
    isMobile: touch,
    // Native controls must follow the chosen app theme even when the system disagrees.
    colorScheme: f.theme === 'light' ? 'dark' : 'light',
    serviceWorkers: 'block',
  })
  await ctx.addInitScript(
    ([theme, style]) => {
      localStorage.setItem('rchat_theme', theme)
      localStorage.setItem('rchat_style', style)
    },
    [f.theme, f.style ?? 'standard'] as const
  )
  if (f.zoom)
    await ctx.addInitScript(zoom => {
      // A scene can change other preferences across navigations, e.g. typing indicators.
      const display = JSON.parse(localStorage.getItem('rchat_display') ?? '{}')
      localStorage.setItem('rchat_display', JSON.stringify({ ...display, v: 1, zoom }))
    }, f.zoom)
  return ctx
}

async function signIn(ctx: BrowserContext, username = 'audit-owner') {
  const page = await ctx.newPage()
  await page.goto(`${BASE}/login/`, { waitUntil: 'domcontentloaded' })
  for (let tries = 0; tries < 4 && page.url().includes('/login'); tries++) {
    await page.getByRole('textbox', { name: 'Username' }).fill(username)
    await page.getByLabel('Password', { exact: true }).fill(PASSWORD)
    await page.locator('form button[type=submit]').last().click()
    await page
      .waitForURL(url => !url.pathname.startsWith('/login'), { timeout: 15000 })
      .catch(() => {})
  }
  await settle(page, 1500)
  return page
}

const s = await seed()
const browser = await chromium.launch({
  args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream'],
})
let faults = 0
try {
  await checkFixedClipping(browser)
  for (const f of FRAMES) {
    if (ONLY_FRAMES.length && !ONLY_FRAMES.includes(f.name)) continue
    const ctx = await context(browser, f)
    const page = await signIn(ctx)
    for (const [name, run] of Object.entries(SCENES)) {
      if (ONLY.length && !ONLY.includes(name)) continue
      const tag = `${f.name} ${name}`
      try {
        for (let i = 0; i < 4 && (await page.getByRole('dialog').count()); i++) {
          await page.keyboard.press('Escape')
          await settle(page, 250)
        }
        if ((await run(page, s, f)) === 'skip') continue
        await settlePanels(page)
        if (f.zoom) {
          const size = await page.evaluate(() =>
            parseFloat(getComputedStyle(document.documentElement).fontSize)
          )
          if (Math.abs(size - f.zoom * 16) > 0.5)
            throw new Error(`Unexpected root font size ${size}`)
        }
        if (process.env.LAYOUT_SHOTS)
          await page.screenshot({ path: `${process.env.LAYOUT_SHOTS}/${f.name}-${name}.png` })
        const m = await measure(page)
        const found = [
          ...layoutIssues(m.layout, m.frame).map(describeIssue),
          ...auditIssues(m.audit, 0.5, f.zoom).map(describeAudit),
        ]
        faults += found.length
        console.log(
          `${found.length ? 'FAIL' : 'ok  '} ${tag}${found.map(x => `\n     ${x}`).join('')}`
        )
      } catch (e) {
        faults++
        console.log(
          `FAIL ${tag}: could not open (${String(e).trim().split('\n').slice(0, 4).join('\n')})`
        )
      }
    }
    await ctx.close()
  }
} finally {
  await browser.close()
}
console.log(faults ? `${faults} layout faults` : 'No layout faults.')
process.exit(faults ? 1 : 0)

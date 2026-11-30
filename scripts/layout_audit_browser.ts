// Run with bun scripts/layout_audit_browser.ts [base url] against a fresh instance (it registers
// its own accounts; the first becomes the site admin) and Playwright Chromium installed. Opens every
// screen and dialog on a desktop and a phone, in the dark and the light theme, and fails on
// overflow, overlap and safe-area faults (lib/layout_check.ts) and on spacing faults: unevenly
// padded surfaces, gaps and padding off the spacing scale, centered rows whose children do not
// share one center line (lib/layout_audit.ts). SCENES=a,b runs only those scenes.
import { chromium, type BrowserContext, type Page } from 'playwright-core'
import { auditIssues, describeAudit, type AuditNode } from '../apps/web/app/lib/layout_audit'
import { describeIssue, layoutIssues, type LayoutNode } from '../apps/web/app/lib/layout_check'

const BASE = process.argv[2] ?? 'http://127.0.0.1:4670'
const PASSWORD = 'layout-audit-password-9'
const ONLY = (process.env.SCENES ?? '').split(',').filter(Boolean)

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
  const hello = await api(
    'POST',
    `/channels/${general}/messages`,
    { content: 'Audit hello' },
    token
  )
  await api('PUT', `/messages/${hello.id}/reactions/${encodeURIComponent('👍')}`, undefined, token)
  await api('PATCH', `/channels/${general}`, { topic: 'Audit topic line' }, token)
  return { token, friend, club: club.name, general }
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
  theme: 'dark' | 'light'
  phone: boolean
}

const FRAMES: Frame[] = [
  { name: 'desktop-dark', width: 1280, height: 800, theme: 'dark', phone: false },
  { name: 'desktop-light', width: 1280, height: 800, theme: 'light', phone: false },
  { name: 'phone-dark', width: 390, height: 844, theme: 'dark', phone: true },
  { name: 'phone-light', width: 390, height: 844, theme: 'light', phone: true },
]

type Scene = (page: Page, s: Seed, f: Frame) => Promise<void | 'skip'>

const settle = (page: Page, ms = 700) => page.waitForTimeout(ms)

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
  if (f.phone) {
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
    await page.locator('button[title="Settings"]:visible').first().click()
    await page.getByRole('dialog').last().waitFor({ timeout: 15000 })
    if (section) await page.locator(`[data-settings-section="${section}"]:visible`).first().click()
    await settle(page)
  }

const admin =
  (path = ''): Scene =>
  async page => {
    await page.goto(`${BASE}/admin/${path}`, { waitUntil: 'domcontentloaded' })
    await settle(page, 2500)
  }

const SCENES: Record<string, Scene> = {
  home: async page => {
    await page.goto(`${BASE}/`, { waitUntil: 'domcontentloaded' })
    await settle(page, 2500)
  },
  channel: async (page, s, f) => {
    await channel(page, s, f)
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
    if (!rounded) throw new Error('The message box has a square corner')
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
    }
    await openMenu(page)
  },
  'drawer-swipe': async (page, s, f) => {
    if (!f.phone) return 'skip'
    await channel(page, s, f)
    const y = f.height / 2
    for (const [x, endX, label] of [
      [100, 350, 'Navigation'],
      [290, 40, 'Members'],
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
    await swipe(page, 100, 350, y)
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
    const tab = (name: string) => nav.getByRole('tab', { name, exact: true })
    const selected = (name: string) => nav.getByRole('tab', { name, selected: true }).waitFor()
    const editor = page.locator('[data-composer]:visible').first()
    const device = await page.context().newCDPSession(page)
    try {
      await device.send('Emulation.setSafeAreaInsetsOverride', { insets: { bottom: 34 } })
      const home = await tab('Home').boundingBox()
      if (!home || home.y + home.height > f.height - 34)
        throw new Error('A phone tab overlaps the home indicator')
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
    await page.getByRole('tablist', { name: 'Inbox', exact: true }).waitFor()
    await page.keyboard.press('ArrowRight')
    await selected('You')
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
    try {
      const inbox = nav.getByRole('tab', { name: /Inbox/ })
      await inbox.locator('[data-ping-badge]').waitFor()
      await inbox.click()
      await page.locator('[data-inbox-item]').filter({ hasText: body }).first().click()
      await page.waitForURL(url => url.pathname.endsWith(`/dm/${dm.id}/`))
      await nav.getByRole('tab', { name: 'Home', selected: true }).waitFor()
      await page.goBack()
      await nav.getByRole('tab', { name: /Inbox/, selected: true }).waitFor()
      await nav.getByRole('tab', { name: 'Home', exact: true }).click()
    } finally {
      await api('DELETE', `/messages/${msg.id}`, undefined, friend)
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
        const row = page.getByRole('button', { name: /^general\b/i }).first()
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
      if (await row.evaluate(el => Number(getComputedStyle(el).opacity) >= 1))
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
      await channel(page, s, f)
    } finally {
      await api('DELETE', `/channels/${muted.id}`, undefined, s.token)
      await friend.leaveIfNew()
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
        (await people.getAttribute('title')) !== label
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
    ['general', 'notifications', 'privacy', 'palette', 'sync', 'p2p'].map(section => [
      `settings-${section}`,
      settings(section),
    ])
  ),
  inbox: async (page, s, f) => {
    await channel(page, s, f)
    await page.locator('[data-inbox-button]:visible').first().click()
    await settle(page, 1000)
  },
  switcher: async page => {
    await page.goto(`${BASE}/`, { waitUntil: 'domcontentloaded' })
    await settle(page, 1500)
    await openMenu(page)
    await page.locator('[data-switcher-tile]:visible').first().click()
    await settle(page)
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
    await page.locator('[aria-label="Emoji"]:visible').first().click()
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
    await page.locator('[aria-label="Create poll"]:visible').first().click()
    await page.getByRole('dialog').last().waitFor({ timeout: 15000 })
    await settle(page)
  },
  'server-settings': async (page, s, f) => {
    await channel(page, s, f)
    await openMenu(page)
    await page.locator('[aria-label="Server settings"]:visible').first().click()
    await page.getByRole('dialog').last().waitFor({ timeout: 15000 })
    await settle(page)
  },
  'add-server': async (page, s, f) => {
    await channel(page, s, f)
    await openMenu(page)
    await page.locator('[title="Add a server"]:visible').first().click()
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
}

// Every visible element, measured for both checkers.
const measure = (page: Page) =>
  page.evaluate(() => {
    const probe = document.createElement('div')
    probe.style.cssText =
      'position:fixed;visibility:hidden;padding:env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left)'
    document.body.appendChild(probe)
    const ps = getComputedStyle(probe)
    const safe = {
      top: parseFloat(ps.paddingTop) || 0,
      right: parseFloat(ps.paddingRight) || 0,
      bottom: parseFloat(ps.paddingBottom) || 0,
      left: parseFloat(ps.paddingLeft) || 0,
    }
    probe.remove()
    const ids = new Map<Element, number>()
    const layout: unknown[] = []
    const audit: unknown[] = []
    const ownText = (el: Element) =>
      [...el.childNodes]
        .filter(n => n.nodeType === 3)
        .map(n => (n.textContent ?? '').trim())
        .join(' ')
        .trim()
    const describe = (el: Element) => {
      const tag = el.tagName.toLowerCase()
      const role = el.getAttribute('role')
      const name =
        el.getAttribute('aria-label') ||
        el.getAttribute('title') ||
        el.getAttribute('placeholder') ||
        ''
      const t = ((el as HTMLElement).innerText || el.textContent || '')
        .trim()
        .replace(/\s+/g, ' ')
        .slice(0, 30)
      return `${tag}${role ? `[${role}]` : ''}${name ? `(${name.slice(0, 40)})` : ''}${t ? ` "${t}"` : ''}`
    }
    const visible = (el: Element) =>
      el.checkVisibility({ opacityProperty: true, visibilityProperty: true })
    // What only a screen reader gets (clipped to one pixel), with everything in it.
    const unseen = new WeakSet<Element>()
    for (const el of document.querySelectorAll('body *')) {
      if (el instanceof SVGElement && !(el instanceof SVGSVGElement)) continue
      const cs = getComputedStyle(el)
      if (cs.display === 'contents' || !visible(el)) continue
      const r = el.getBoundingClientRect()
      if (r.width === 0 || r.height === 0) continue
      if (
        (el.parentElement && unseen.has(el.parentElement)) ||
        (cs.position === 'absolute' && r.width <= 1 && r.height <= 1 && cs.overflowX !== 'visible')
      ) {
        unseen.add(el)
        continue
      }
      let p = el.parentElement
      while (p && !ids.has(p)) p = p.parentElement
      ids.set(el, layout.length)
      const neg = (v: string) => Math.max(0, -parseFloat(v) || 0)
      const label = describe(el)
      layout.push({
        id: layout.length,
        parent: p ? ids.get(p) : null,
        label,
        box: { left: r.left, top: r.top, right: r.right, bottom: r.bottom },
        flow: cs.position !== 'absolute' && cs.position !== 'fixed',
        inline: cs.display === 'inline',
        clipX: cs.overflowX !== 'visible',
        clipY: cs.overflowY !== 'visible',
        scrollX: cs.overflowX === 'auto' || cs.overflowX === 'scroll',
        scrollY: cs.overflowY === 'auto' || cs.overflowY === 'scroll',
        ellipsis: cs.textOverflow === 'ellipsis',
        content:
          !!ownText(el) || el.matches('button,input,textarea,select,img,svg,a[href],[role=button]'),
        bleed: {
          left: neg(cs.marginLeft),
          top: neg(cs.marginTop),
          right: neg(cs.marginRight),
          bottom: neg(cs.marginBottom),
        },
      })
      if (el.matches('button,input,textarea,select,a,[role=button]')) continue
      const bg = cs.backgroundColor
      const painted = bg !== 'transparent' && !/rgba\([^)]*,\s*0\)$/.test(bg)
      const ringed = ['Top', 'Right', 'Bottom', 'Left'].every(
        side => parseFloat(cs.getPropertyValue(`border-${side.toLowerCase()}-width`)) > 0
      )
      const flex = cs.display === 'flex' || cs.display === 'inline-flex'
      const grid = cs.display === 'grid' || cs.display === 'inline-grid'
      const kids = [...el.children].filter(c => {
        const k = getComputedStyle(c)
        return visible(c) && k.position !== 'absolute' && k.position !== 'fixed'
      })
      const centered =
        flex && cs.flexDirection === 'row' && cs.alignItems === 'center' && kids.length > 1
      const gapOf = (v: string) => (v === 'normal' ? 0 : parseFloat(v) || 0)
      audit.push({
        label,
        // A bottom sheet pads its bottom for the home indicator, under its grip.
        surface: (painted || ringed) && !el.hasAttribute('data-sheet'),
        padding: {
          top: parseFloat(cs.paddingTop) || 0,
          right: parseFloat(cs.paddingRight) || 0,
          bottom: parseFloat(cs.paddingBottom) || 0,
          left: parseFloat(cs.paddingLeft) || 0,
        },
        gap:
          (flex || grid) && kids.length > 1
            ? { row: gapOf(cs.rowGap), column: gapOf(cs.columnGap) }
            : null,
        centers:
          centered && cs.flexWrap === 'nowrap'
            ? kids.map(c => {
                const b = c.getBoundingClientRect()
                return (b.top + b.bottom) / 2
              })
            : null,
        wrapped:
          centered && cs.flexWrap !== 'nowrap'
            ? kids.map(c => {
                const b = c.getBoundingClientRect()
                return { top: b.top, bottom: b.bottom }
              })
            : null,
      })
    }
    return { layout, audit, frame: { width: innerWidth, height: innerHeight, safe } }
  })

async function context(browser: Awaited<ReturnType<typeof chromium.launch>>, f: Frame) {
  const ctx = await browser.newContext({
    viewport: { width: f.width, height: f.height },
    hasTouch: f.phone,
    isMobile: f.phone,
    colorScheme: f.theme,
    serviceWorkers: 'block',
  })
  await ctx.addInitScript(theme => localStorage.setItem('rchat_theme', theme), f.theme)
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
  for (const f of FRAMES) {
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
        const m = await measure(page)
        const found = [
          ...layoutIssues(m.layout as LayoutNode[], m.frame).map(describeIssue),
          ...auditIssues(m.audit as AuditNode[]).map(describeAudit),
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

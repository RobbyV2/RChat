// Run with bun scripts/community_browser.ts [base url] against a fresh instance (it registers its
// own accounts; the first becomes the site admin) and Playwright Chromium installed. Walks the
// community features with three accounts and two P2P identities, on a desktop and a phone, in the
// dark and light themes. Covers system reactions, message deadlines, onboarding with a waiting room and approval, a word filter and a log
// card, a role panel, command history, welcome and channel picks, widget joins, XP, giveaways,
// staff safety, tickets, reminders, and an automation that a P2P member's
// device runs. Fails on a missed step, a page error or a page wider than its screen.
// CHECKS=a,b runs only those checks. SHOTS=<dir> keeps a screenshot of each step.
// CHECKS=p2p_content also needs a running local bridge, WIDGET_BRIDGE=on, GUEST_CHAT_ENABLED=on
// and OUTGOING_WEBHOOKS=true. It creates a hook for poll closures but sends no deliveries.
// CHECKS=p2p_storage checks both devices' stored rows before and after a reload.
// CHECKS=p2p_move exports an encrypted identity with a file into a fresh browser profile.
// CHECKS=p2p_tabs checks the reader snapshot, live updates and Use here.
// CHECKS=p2p_call checks incoming microphone audio on both ends of a direct call.
// BROWSER=firefox runs these checks in Playwright Firefox.
import { chromium, firefox, type Locator, type Page } from 'playwright-core'
import { join } from 'node:path'
import { readFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { openAccountSettings } from './browser_account'
import { responseBody } from './browser_api'

const BASE = process.argv[2] ?? 'http://127.0.0.1:4670'
const PASSWORD = 'community-check-password-9'
const ONLY = (process.env.CHECKS ?? '').split(',').filter(Boolean)
const SHOTS = process.env.SHOTS
const FIREFOX = process.env.BROWSER === 'firefox'
// A random base-36 suffix can trigger the receiving user's word filter, even in
// forwarded server names. Keep test accounts and rooms unique with decimal digits.
const RUN = String(Date.now()).slice(-10)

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

const until = async (fn: () => Promise<boolean>, ms = 30000, every = 250) => {
  const end = Date.now() + ms
  while (Date.now() < end) {
    if (await fn().catch(() => false)) return true
    await new Promise(r => setTimeout(r, every))
  }
  return false
}

function must(ok: boolean, what: string): asserts ok {
  if (!ok) throw new Error(what)
}

const plain = (s: string) => s.replaceAll('⁠', '')

interface User {
  username: string
  token: string
}

const register = async (name: string): Promise<User> => {
  const username = name + RUN
  const { token } = await api('POST', '/auth/register', {
    username,
    password: PASSWORD,
    avatar_kind: 'identicon',
  })
  return { username, token }
}

type Size = 'desktop' | 'phone'
type Theme = 'dark' | 'light'

const errors: string[] = []

interface CallWindow extends Window {
  callPeers: RTCPeerConnection[]
}

async function receivedAudio(page: Page) {
  return page.evaluate(async () => {
    let bytes = 0
    for (const peer of (window as unknown as CallWindow).callPeers) {
      if (peer.connectionState !== 'connected') continue
      const stats = await peer.getStats()
      stats.forEach(s => {
        if (s.type === 'inbound-rtp' && (s.kind === 'audio' || s.mediaType === 'audio'))
          bytes += s.bytesReceived ?? 0
      })
    }
    return bytes
  })
}

async function signIn(user: User, size: Size, theme: Theme) {
  const phone = size === 'phone'
  const ctx = await browser.newContext({
    viewport: phone ? { width: 390, height: 844 } : { width: 1280, height: 800 },
    hasTouch: phone,
    isMobile: phone && !FIREFOX,
    colorScheme: theme,
    deviceScaleFactor: FIREFOX ? (theme === 'dark' ? 1.5 : 1.25) : 1,
    serviceWorkers: 'block',
  })
  await ctx.addInitScript(theme => localStorage.setItem('rchat_theme', theme), theme)
  if (ONLY.includes('p2p_content')) {
    await ctx.addInitScript(() => sessionStorage.setItem('rchat_badge_local', '1'))
  }
  if (ONLY.includes('p2p_call')) {
    await ctx.addInitScript(() => {
      const peers: RTCPeerConnection[] = []
      ;(window as unknown as CallWindow).callPeers = peers
      window.RTCPeerConnection = class extends RTCPeerConnection {
        constructor(config?: RTCConfiguration) {
          super(config)
          peers.push(this)
        }
      }
    })
  }
  const page = await ctx.newPage()
  page.setDefaultTimeout(30000)
  page.on('pageerror', e => errors.push(`${user.username}: ${e.message}`))
  await page.goto(`${BASE}/login/`, { waitUntil: 'domcontentloaded' })
  for (let tries = 0; tries < 4 && page.url().includes('/login'); tries++) {
    await page.getByRole('textbox', { name: 'Username' }).fill(user.username)
    await page.getByLabel('Password', { exact: true }).fill(PASSWORD)
    await page.locator('form button[type=submit]').last().click()
    await page
      .waitForURL(url => !url.pathname.startsWith('/login'), { timeout: 15000 })
      .catch(() => {})
  }
  await page.waitForTimeout(1500)
  return page
}

async function at(user: User, size: Size, theme: Theme, server: string, channel: number) {
  const page = await signIn(user, size, theme)
  await page.goto(`${BASE}/s/${server}/${channel}/`, { waitUntil: 'domcontentloaded' })
  return page
}

const composer = (page: Page) => page.locator('textarea[data-composer]:visible').first()

const send = async (page: Page, text: string) => {
  await composer(page).waitFor({ timeout: 60000 })
  await composer(page).fill(text)
  await page.keyboard.press('Enter')
}

const sees = (page: Page | Locator, text: string, ms = 30000) =>
  until(async () => (await page.getByText(text).count()) > 0, ms)

// The page fits its screen; a screenshot of it goes to SHOTS.
async function looked(page: Page, name: string) {
  const wide = await page.evaluate(() => {
    const doc = document.scrollingElement ?? document.documentElement
    return doc.scrollWidth > doc.clientWidth + 1
  })
  must(!wide, `${name}: the page is wider than the screen`)
  if (SHOTS) await page.screenshot({ path: join(SHOTS, `community-${name}.png`) })
}

async function serverSettings(page: Page, section: string) {
  const menu = page.locator('[aria-label="Menu"]:visible').first()
  const gear = page.locator('[aria-label="Server settings"]:visible').first()
  must(
    await until(async () => (await gear.count()) + (await menu.count()) > 0, 60000),
    'the server view loads'
  )
  if (!(await gear.count())) await menu.click()
  await gear.click()
  await page.locator(`[data-settings-section="${section}"]:visible`).first().click()
}

async function messages(
  channel: number,
  token: string
): Promise<{ id: number; content: string }[]> {
  const list = await api('GET', `/channels/${channel}/messages`, undefined, token)
  return Array.isArray(list) ? list : []
}

const close = (page: Page) => page.context().close()

async function server(name: string, ...members: User[]) {
  const sv = await api('POST', '/servers', { name: name + RUN }, alice.token)
  for (const m of members) await api('POST', `/servers/${sv.name}/join`, {}, m.token)
  const general: number = sv.channels.find((c: { kind: string }) => c.kind === 'text').id
  return { n: sv.name as string, general }
}

const role = (n: string, name: string, perms = 0) =>
  api('POST', `/servers/${n}/roles`, { name, color: '#1565c0', perms }, alice.token)

const automation = async (n: string, body: unknown) => {
  const made = await api('POST', `/servers/${n}/automations`, { body }, alice.token)
  must(made.status === 'ok', `automation ${JSON.stringify(made).slice(0, 200)}`)
  return made
}

const KICK = 4

const CHECKS: Record<string, () => Promise<void>> = {
  p2p_tabs: async () => {
    const first = await signIn(alice, 'desktop', 'dark')
    await turnOnP2p(first, 'Alice')
    const room = 'Before' + RUN
    await createP2pRoom(first, room)
    const next = await first.context().newPage()
    next.setDefaultTimeout(30000)
    next.on('pageerror', e => errors.push('reader: ' + e.message))
    await next.goto(BASE + '/', { waitUntil: 'domcontentloaded' })
    const useHere = (page: Page) => page.locator('[data-p2p-use-here]').first()
    const seesRoom = async (page: Page, name: string) => {
      await page
        .locator('[aria-label*="' + name + '"]:visible')
        .first()
        .waitFor()
    }
    await openP2p(next, useHere(next))
    await seesRoom(next, room)
    const during = 'During' + RUN
    await createP2pRoom(first, during)
    await seesRoom(next, during)
    await looked(next, 'p2p-reader')
    await useHere(next).click()
    await openP2p(next, next.locator('[data-p2p-status="online"]'))
    await openP2p(first, useHere(first))
    const after = 'After' + RUN
    await createP2pRoom(next, after)
    await seesRoom(first, after)
    await seesRoom(first, room)
    await looked(first, 'p2p-reader-after-handoff')
    await close(first)
  },
  p2p_call: async () => {
    const caller = await signIn(alice, 'desktop', 'dark')
    const peer = await signIn(bob, 'phone', 'light')
    await turnOnP2p(caller, 'Alice')
    await turnOnP2p(peer, 'Bob')
    const drawer = peer
      .locator('[data-drawer]:visible')
      .filter({ has: peer.locator('[aria-label="Peer-to-peer"]') })
      .first()
    if (await drawer.isVisible()) {
      const backdrop = drawer.locator('[data-backdrop]')
      const bounds = await backdrop.boundingBox()
      must(!!bounds, 'the phone drawer can be dismissed')
      await backdrop.tap({ position: { x: bounds.width - 3, y: bounds.height / 2 } })
      await drawer.waitFor({ state: 'hidden' })
    }
    await peer.getByRole('button', { name: 'Show my code' }).first().click()
    const code = await peer.locator('textarea[data-p2p-card]').inputValue()
    await peer.keyboard.press('Escape')
    await caller.getByRole('button', { name: 'Add contact' }).first().click()
    await caller.getByRole('textbox', { name: 'Contact code' }).fill(code)
    await caller.getByRole('button', { name: 'Send request' }).click()
    const request = peer.locator('section[aria-label="Message requests"]')
    await request.getByRole('button', { name: 'Accept' }).first().click()
    await caller.locator('[data-presence="online"]').first().waitFor()
    const direct = (p: Page) =>
      p.getByRole('button', { name: 'Call, direct (P2P)', exact: true }).first()
    for (const [page, name] of [
      [caller, 'Bob'],
      [peer, 'Alice'],
    ] as const) {
      if (await page.getByRole('dialog', { name: 'P2P contact' }).count())
        await page.keyboard.press('Escape')
      await page.locator('button[data-contact]:visible', { hasText: name }).first().click()
      await direct(page).waitFor()
    }
    await direct(caller).click()
    await peer.locator('[data-call-banner] button[aria-label="Accept"]').click()
    for (const page of [caller, peer]) {
      await page.locator('[data-call-head]', { hasText: 'In call with' }).first().waitFor()
      must(
        await until(async () => (await receivedAudio(page)) > 0),
        'incoming audio reaches each peer'
      )
    }
    await looked(caller, 'direct-call-dark')
    await looked(peer, 'direct-call-phone-light')
    await peer.locator('button[aria-label^="Leave call"]:visible').first().click()
    // Keep both peers online until both can place another call.
    for (const page of [caller, peer]) {
      await page.locator('[data-call-head]').first().waitFor({ state: 'hidden' })
      await direct(page).waitFor()
    }
    await close(caller)
    await close(peer)
  },
  p2p_move: async () => {
    const original = await signIn(alice, 'desktop', 'dark')
    const peer = await signIn(bob, 'desktop', 'light')
    const button = (p: Page, name: string) => p.getByRole('button', { name, exact: true }).first()
    const room = 'Move' + RUN
    const file = 'attachment-' + RUN + '.bin'
    const bytes = Buffer.alloc(3 * 1024 * 1024, 36)
    const pass = 'moving this test identity ' + RUN
    await turnOnP2p(original, 'Alice')
    await turnOnP2p(peer, 'Bob')
    await p2pRoom(original, peer, room)
    await send(peer, 'Before the move')
    must(await sees(original, 'Before the move'), 'the original has room history')
    await original.locator('[data-p2p-channel-pane] input[type=file]').first().setInputFiles({
      name: file,
      mimeType: 'application/octet-stream',
      buffer: bytes,
    })
    const field = composer(original)
    await field.fill('An attachment')
    must(
      await until(
        async () => {
          if (await field.inputValue()) await field.press('Enter')
          return !(await field.inputValue())
        },
        30000,
        600
      ),
      'the attachment was sent'
    )
    const row = (p: Page) => p.locator('[data-p2p-file]', { hasText: file }).first()
    await row(peer).waitFor()

    // Exercise the browser download path, avoiding a native save dialog under automation.
    await original.evaluate(() => Reflect.deleteProperty(window, 'showSaveFilePicker'))
    await openAccountSettings(original)
    await original.locator('[data-settings-section="sync"]:visible').first().click()
    await original.getByLabel('Include P2P identity and history').check()
    await original.getByLabel('Passphrase', { exact: true }).fill(pass)
    await original.getByLabel('Passphrase again').fill(pass)
    await original.getByLabel('Include downloaded attachments').check()
    await button(original, 'Create export').click()
    await button(original, 'Download file').waitFor({ timeout: 90000 })
    await looked(original, 'p2p-move-export')
    const [download] = await Promise.all([
      original.waitForEvent('download'),
      button(original, 'Download file').click(),
    ])
    const archive = await readFile(await download.path())
    await download.delete()
    must(
      archive.length > bytes.length && archive.includes('RCHATFILES1'),
      'the export carries files'
    )
    const destination = await signIn(alice, 'phone', 'light')
    const off = button(destination, 'Turn on P2P')
    await openP2p(destination, off)
    await off.click()
    await button(destination, 'I trust this app').click()
    await destination.getByRole('textbox', { name: 'Identity name', exact: true }).fill('Alice')
    await button(destination, 'Continue').click()
    const [picker] = await Promise.all([
      destination.waitForEvent('filechooser'),
      button(destination, 'Import a .rchat file').click(),
    ])
    await picker.setFiles({
      name: 'identity.rchat',
      mimeType: 'application/octet-stream',
      buffer: archive,
    })
    const phrase = destination.getByLabel('Passphrase for the P2P data', { exact: true })
    await phrase.fill(pass + ' wrong')
    await button(destination, 'Unlock').click()
    must(await sees(destination, 'Wrong passphrase', 90000), 'wrong passphrase rejected')
    await phrase.fill(pass)
    await button(destination, 'Unlock').click()
    must(await sees(destination, 'browser takes over', 90000), 'the fresh profile takes over')
    await looked(destination, 'p2p-move-preview')
    await button(destination, 'Import').click()
    // Keep the exporting browser alive through takeover. The old copy must remain explicitly
    // read-only and announce that its data is stale, rather than continuing to look current.
    const moving = original.locator('[data-p2p-moving]:visible')
    await original.keyboard.press('Escape')
    must(
      await until(async () => {
        await openP2p(original, original.locator('[data-p2p-status]'))
        return (await moving.count()) > 0
      }, 90000),
      'the exported browser marks its stale identity as read-only'
    )
    must(
      await sees(
        original,
        'You exported your P2P data to move it. Sending is paused here so nothing is lost.',
        1000
      ),
      'the stale browser explains that sending is paused'
    )
    await looked(original, 'p2p-moved-old-copy')
    const tile = destination.locator('[aria-label*="' + room + '"]:visible').first()
    await openP2p(destination, tile)
    await tile.click()
    must(await sees(destination, 'Before the move'), 'room history restored')
    const [saved] = await Promise.all([
      destination.waitForEvent('download'),
      row(destination).getByRole('button', { name: /^Save/ }).first().click(),
    ])
    const copy = await readFile(await saved.path())
    await saved.delete()
    must(copy.equals(bytes), 'saved attachment matches every byte')
    await send(destination, 'After the move')
    must(await sees(peer, 'After the move', 60000), 'peer receives a new message')
    await send(peer, 'Welcome back')
    must(await sees(destination, 'Welcome back', 60000), 'the moved identity receives a reply')
    await looked(destination, 'p2p-move-room')
    await close(destination)
    await close(original)
    await close(peer)
  },
  p2p_storage: async () => {
    const A = await signIn(alice, 'desktop', 'light')
    const B = await signIn(bob, 'phone', 'dark')
    await turnOnP2p(A, 'Alice')
    await turnOnP2p(B, 'Bob')
    const name = 'Storage' + RUN
    await p2pRoom(A, B, name)
    const tile = (p: Page) => p.locator(`[aria-label*="${name}"]:visible`).first()
    const before = 'Message sent before encryption'
    const after = 'Message sent after encryption'
    await send(B, before)
    must(await sees(A, before), 'Alice receives the earlier message')
    await tile(A).click({ button: 'right' })
    await A.getByRole('menuitem', { name: 'Server Settings' }).click()
    const label = 'Encrypt stored messages'
    await A.getByRole('switch', { name: label }).click()
    const prompt = A.getByRole('dialog', { name: label })
    await prompt.getByText('Also encrypt earlier messages').click()
    await prompt.getByRole('button', { name: 'Turn on' }).click()
    await prompt.waitFor({ state: 'hidden' })
    await A.keyboard.press('Escape')
    must(await until(() => sealedMessages(B, 1)), 'Bob seals the earlier message')
    await send(A, after)
    must(await sees(B, after), 'Bob receives the new message')
    for (const [who, page] of [
      ['alice', A],
      ['bob', B],
    ] as const) {
      must(await until(() => sealedMessages(page)), `${who} stores both messages sealed`)
      await page.reload({ waitUntil: 'domcontentloaded' })
      await openP2p(page, tile(page))
      await tile(page).click()
      must(await sees(page, before), `${who} can read the earlier message after reload`)
      must(await sees(page, after), `${who} can read the new message after reload`)
      must(await sealedMessages(page), `${who} keeps the stored messages sealed`)
      await looked(page, 'p2p-storage-' + who)
    }
    await close(A)
    await close(B)
  },
  p2p_content: async () => {
    const A = await signIn(alice, 'desktop', 'dark')
    const B = await signIn(bob, 'phone', 'light')
    await turnOnP2p(A, 'Alice')
    await turnOnP2p(B, 'Bob')
    const name = 'Harbor' + RUN
    const destination = 'Lighthouse' + RUN
    await createP2pRoom(B, destination)
    await openP2p(B, B.locator('[aria-label="Create or join a P2P server"]:visible'))
    await p2pRoom(A, B, name)
    const button = (page: Page | Locator, name: string) =>
      page.getByRole('button', { name, exact: true })
    const section = async (tab: string) => {
      console.log('P2P settings', tab)
      await A.locator(`[aria-label*="${name}"]:visible`).first().click({ button: 'right' })
      await A.getByRole('menuitem', { name: 'Server Settings' }).click()
      await A.locator(`[data-settings-section="${tab}"]:visible`).first().click()
    }
    const enable = async (scope: Locator, label: string) => {
      const field = scope.getByRole('switch', { name: label })
      await field.click()
      must(await until(async () => (await field.getAttribute('aria-checked')) === 'true'), label)
    }
    await section('visitors')
    const visitors = A.locator('[data-p2p-visitors]')
    await button(visitors, 'Publish').click()
    await button(visitors, 'Stop publishing').waitFor({ timeout: 90000 })
    await enable(visitors, 'Anyone can read this server')
    await enable(visitors, 'Guests can send messages')
    const frames = visitors.locator('[data-frames]')
    const origins = frames.getByPlaceholder('https://community.example')
    const allowed = 'https://community.example\nhttps://news.example'
    await origins.fill(allowed)
    await button(frames, 'Save widget').click()
    await button(frames, 'Copy embed code').waitFor()
    must((await origins.inputValue()) === allowed, 'The frame keeps both origins')
    await looked(A, 'p2p-visitors-desktop-dark')
    const publication = A.waitForResponse(r => r.url().includes('/bridge/publications/') && r.ok())
    await button(visitors, 'Copy public link').click()
    const { id } = await responseBody<{ id: string }>(await publication)
    await A.keyboard.press('Escape')
    const guest = await browser.newPage({ serviceWorkers: 'block' })
    guest.on('pageerror', e => errors.push(e.message))
    await guest.goto(`${BASE}/login/`)
    await button(guest, 'Continue as a guest').click()
    await guest.waitForURL(url => !url.pathname.startsWith('/login'))
    await guest.goto(`${BASE}/room/${id}/`)
    await guest.locator('[data-room-visit]').getByText('# general', { exact: true }).click()
    const message = 'Hello from a visitor'
    const guestText = guest.locator('[data-visit-composer] textarea')
    await guestText.fill(message)
    const posted = guest.waitForResponse(
      r => r.url().endsWith('/guest-messages') && r.request().method() === 'POST'
    )
    await guestText.press('Enter')
    const result = await posted
    must(result.ok(), 'Guest message arrives at the bridge')
    await B.getByText(message, { exact: true }).first().waitFor()
    await looked(B, 'p2p-guest-phone-light')
    await A.getByText(message, { exact: true }).first().click({ button: 'right' })
    await A.getByRole('menuitem', { name: 'Pause guest posting' }).click()
    await button(A, 'Pause posting').click()
    must(
      await until(
        async () => typeof (await (await guest.request.get(result.url())).json()) === 'number'
      ),
      'The bridge applied the guest pause'
    )
    await guestText.fill('After pause')
    const refused = guest.waitForResponse(
      r => r.url() === result.url() && r.request().method() === 'POST'
    )
    await guestText.press('Enter')
    must((await refused).status() === 403, 'The paused guest cannot post again')
    await guest
      .locator('[data-visit-composer]')
      .getByText(/paused/i)
      .waitFor()
    await close(guest)
    await section('webhooks')
    await button(A, 'New webhook').click()
    await A.getByPlaceholder('Deploy bot').fill('Release bot')
    await button(A, 'Create webhook').click()
    await button(A, 'Done').click()
    await button(A, 'New outgoing webhook').click()
    await A.getByPlaceholder('Moderation log').fill('Poll alerts')
    await A.getByPlaceholder('https://example.com/hooks/chat').fill(
      'https://example.com/hooks/chat'
    )
    await A.getByText('Message sent', { exact: true }).click()
    await A.getByText('Poll ended', { exact: true }).click()
    await button(A, 'Create').click()
    await button(A, 'Done').click()
    await A.locator('[data-webhook="Release bot"]').waitFor()
    await A.locator('[data-out-webhook]').getByText('Poll alerts', { exact: true }).waitFor()
    await looked(A, 'p2p-webhooks-desktop-dark')
    await A.keyboard.press('Escape')
    await section('channels')
    const general = A.locator('[data-channel-row="general"]')
    await enable(general, 'Announcement channel')
    await enable(general, 'Publish every message')
    await button(B, 'Follow channel').click()
    const follow = B.getByRole('dialog', { name: 'Follow #general' })
    await follow.getByRole('combobox', { name: 'Server' }).selectOption({ label: destination })
    await follow.getByRole('combobox', { name: 'Channel' }).selectOption({ label: '#general' })
    await button(follow, 'Follow').click()
    await follow.waitFor({ state: 'hidden' })
    await button(general, 'Followers (1)').click()
    await A.getByRole('dialog', { name: 'Followers of #general' }).getByText(destination).waitFor()
    await looked(A, 'p2p-followers-desktop-dark')
    await A.keyboard.press('Escape')
    await A.keyboard.press('Escape')
    await openP2p(B, B.locator(`[aria-label*="${destination}"]:visible`))
    await B.locator(`[aria-label*="${destination}"]:visible`).first().click()
    const post = 'News from the harbor'
    await send(A, post)
    await B.getByText(post, { exact: true }).first().waitFor()
    await B.locator('[data-forward-pill]')
      .filter({ hasText: name })
      .getByText('Followed from')
      .waitFor()
    await looked(B, 'p2p-followed-phone-light')
    await close(A)
    await close(B)
  },
  'timers-and-reactions': async () => {
    const { n, general } = await server('timers', bob)
    const short = await role(n, 'Short messages')
    await api(
      'POST',
      `/servers/${n}/roles/${short.id}/assign`,
      { username: bob.username },
      alice.token
    )
    const owner = await at(alice, 'desktop', 'dark', n, general)
    const join = owner.locator('[data-system="join"]').last()
    await join.focus()
    await owner.keyboard.press('=')
    const picker = owner.getByRole('dialog', { name: 'Add reaction' })
    await picker.locator('[data-cell]').first().click()
    const chip = join.locator('[data-reaction]').first()
    await chip.waitFor()
    const emoji = await chip.getAttribute('data-reaction')
    must(!!emoji, 'keyboard reaction on a join')
    await looked(owner, 'join-desktop-dark')
    await serverSettings(owner, 'channels')
    const channel = owner.getByLabel('Messages in this channel', { exact: true }).first()
    await channel.selectOption('3600')
    const saved = async (kind: 'channels' | 'roles', id: number, seconds: number) =>
      until(async () => {
        const detail = await api('GET', `/servers/${n}`, undefined, alice.token)
        return detail[kind].some(
          (item: { id: number; disappear_seconds?: number }) =>
            item.id === id && item.disappear_seconds === seconds
        )
      })
    must(await saved('channels', general, 3600), 'channel timer saved')
    await looked(owner, 'channel-timer-desktop-dark')
    await owner.locator('[data-settings-section="roles"]:visible').first().click()
    const memberRole = owner.getByLabel('Messages sent by members of this role', { exact: true })
    await memberRole.selectOption('300')
    must(await saved('roles', short.id, 300), 'role timer saved')
    await looked(owner, 'role-timer-desktop-dark')
    await owner.keyboard.press('Escape')
    await owner.locator('[data-post-timer="3600"]:visible').first().waitFor()
    const member = await at(bob, 'phone', 'light', n, general)
    await member.locator('[data-post-timer="300"]:visible').first().waitFor()
    const same = member.locator('[data-system="join"]').last().locator('[data-reaction]').first()
    must((await same.getAttribute('data-reaction')) === emoji, 'join reaction after a fresh login')
    await same.tap()
    must(
      await until(async () => (await chip.textContent())?.includes('2') === true),
      'reaction reaches the owner'
    )
    await looked(member, 'join-phone-light')
    await same.tap()
    must(
      await until(async () => (await chip.textContent())?.includes('1') === true),
      'reaction withdrawal'
    )
    await send(member, 'A short message')
    must(
      await until(async () => {
        const list = await api('GET', `/channels/${general}/messages`, undefined, alice.token)
        return list.some(
          (m: { content: string; created_at: number; expires_at?: number }) =>
            m.content === 'A short message' && m.expires_at === m.created_at + 300
        )
      }),
      'the accepted message uses the shorter sender timer'
    )
    await close(member)
    await close(owner)
  },

  onboarding: async () => {
    const { n } = await server('gate', carol)
    const room = await api('POST', `/servers/${n}/channels`, { name: 'waiting-room' }, alice.token)
    const mods = await role(n, 'Mods', KICK)
    const gamer = await role(n, 'Gamer')
    await api(
      'POST',
      `/servers/${n}/roles/${mods.id}/assign`,
      { username: carol.username },
      alice.token
    )
    await api(
      'PUT',
      `/servers/${n}/onboarding`,
      {
        enabled: true,
        pending_view: 'waiting_room',
        waiting_room: [room.id],
        requirements: { approval: true },
        rules: {
          intro: 'Read these first',
          items: [{ id: 'kind', text: 'Be kind to each other' }],
        },
        questions: [
          {
            id: 'play',
            title: 'Do you play?',
            kind: 'single',
            required: true,
            when: 'before',
            options: [
              { id: 'yes', label: 'Yes', roles: [gamer.id] },
              { id: 'no', label: 'No' },
            ],
          },
        ],
      },
      alice.token
    )
    const owner = await at(alice, 'desktop', 'light', n, room.id)
    await serverSettings(owner, 'onboarding')
    const editor = owner.locator('[data-onboarding-editor]:visible').first()
    await editor.getByRole('button', { name: 'Add application question' }).click()
    await editor
      .getByLabel('Application question 1', { exact: true })
      .fill('What would you like to build?')
    await editor.getByLabel('Answer limit (characters)').fill('50')
    await editor.getByRole('button', { name: 'Save', exact: true }).click()
    must(await sees(editor, 'Saved.'), 'the owner saves an application form')
    await close(owner)
    const joined = await api('POST', `/servers/${n}/join`, {}, bob.token)
    must(joined.gate?.state === 'pending', 'bob waits')
    must(
      joined.gate.missing.some((step: { kind: string }) => step.kind === 'application'),
      'a required question prevents admission'
    )
    const seen = await api('GET', `/servers/${n}`, undefined, bob.token)
    must(
      seen.channels.every((c: { id: number }) => c.id === room.id),
      'a pending member sees only the waiting room'
    )
    const page = await at(bob, 'desktop', 'dark', n, room.id)
    const banner = page.locator('[data-join-banner]:visible').first()
    must(await until(() => banner.isVisible(), 60000), 'the join banner')
    await looked(page, 'onboarding-banner-desktop-dark')
    await banner.getByRole('button', { name: 'Finish joining' }).click()
    const steps = page.getByRole('dialog', { name: 'Finish joining' })
    await steps.getByRole('checkbox', { name: /read the rules and agree/ }).check()
    await steps.getByRole('button', { name: 'Agree', exact: true }).click()
    await steps.getByRole('radio', { name: 'Yes' }).check()
    const submit = steps.getByRole('button', { name: 'Submit application' })
    const answer = steps.getByRole('textbox', { name: /What would you like to build/ })
    await answer.fill('  ')
    must(await submit.isDisabled(), 'empty application is not submitted')
    await answer.fill('a'.repeat(51))
    must(await submit.isDisabled(), 'an answer over the limit is not submitted')
    await answer.fill('A small greenhouse')
    await submit.click()
    must(await sees(steps, 'Answers saved.'), 'the server accepted the application')
    must(await sees(steps, 'Still to do'), 'approval is still to do')
    await looked(page, 'onboarding-steps-desktop-dark')
    await page.keyboard.press('Escape')

    const mod = await at(carol, 'phone', 'light', n, room.id)
    await serverSettings(mod, 'onboarding')
    const waiting = mod.locator('[data-waiting-list]:visible').first()
    const row = waiting.locator(`[data-waiting="${bob.username}"]`)
    await row.waitFor()
    must(await sees(row, 'What would you like to build?'), 'a moderator sees the question')
    must(await sees(row, 'A small greenhouse'), 'a moderator sees the written answer')
    must(await sees(row, 'Do you play?'), 'the choice question is readable')
    await looked(mod, 'onboarding-waiting-phone-light')
    await waiting.getByRole('button', { name: 'Let in', exact: true }).click()
    must(await until(async () => (await row.count()) === 0), 'the waiting row goes')
    await close(mod)

    must(await until(async () => !(await banner.isVisible()), 60000), 'bob is in without a reload')
    must(
      await until(async () => (await page.getByText('general', { exact: true }).count()) > 0),
      'the channels open to him without a reload'
    )
    const [member] = await api(
      'GET',
      `/servers/${n}/members?usernames=${bob.username}`,
      undefined,
      alice.token
    )
    must(member?.role_ids?.includes(gamer.id), 'the answer gave Gamer')
    await looked(page, 'onboarding-in-desktop-dark')
    await close(page)
  },

  welcome: async () => {
    const { n, general } = await server('guide')
    const art = await api('POST', `/servers/${n}/channels`, { name: 'art' }, alice.token)
    const path = `/servers/${n}/onboarding`
    await api(
      'PUT',
      path,
      {
        enabled: true,
        default_channels: [general],
        welcome: {
          message: 'Welcome to the studio',
          recommended: [{ channel: general, text: 'Start here' }],
          todos: [{ id: 'intro', kind: 'custom', text: 'Prepare an introduction' }],
        },
      },
      alice.token
    )
    await api('POST', `/servers/${n}/join`, {}, bob.token)
    const progress = async () => (await api('GET', path, undefined, bob.token)).me
    const page = await at(bob, 'phone', 'light', n, general)
    const guide = page.locator('[data-server-guide]:visible')
    await guide.waitFor({ timeout: 60000 })
    must(await sees(guide, 'Welcome to the studio'), 'the welcome guide opens')
    await guide.getByRole('checkbox', { name: 'Prepare an introduction' }).click()
    must(
      await until(async () => {
        const me = await progress()
        return me.welcome_seen_at && me.todos.includes('intro')
      }),
      'the welcome and completed item persisted'
    )
    await looked(page, 'welcome-phone-light')
    await guide.getByRole('button', { name: 'Channels and roles' }).click()
    const browse = page.locator('[data-browse-channels]:visible')
    const artRow = browse.getByRole('checkbox', { name: '#art', exact: true })
    const all = browse.getByRole('switch', { name: 'Show all channels' })
    must(!(await artRow.isChecked()), 'only the default channel was selected')
    await artRow.click()
    must(await until(async () => (await progress()).picked.includes(art.id)), 'added art')
    await all.click()
    must(await until(async () => (await progress()).mode === 'all'), 'showing every channel')
    await all.click()
    must(
      await until(async () => (await progress()).mode === 'picked' && (await artRow.isEnabled())),
      'using saved choices'
    )
    must(await artRow.isChecked(), 'showing all channels preserved the selection')
    await looked(page, 'curation-phone-light')
    await artRow.click()
    must(await until(async () => !(await progress()).picked.includes(art.id)), 'removed art')
    await browse.getByRole('button', { name: 'Done', exact: true }).click()
    await page.reload({ waitUntil: 'domcontentloaded' })
    await composer(page).waitFor()
    must(!(await guide.isVisible()) && !(await progress()).welcome_due, 'welcome shown once')
    await close(page)
  },

  widget: async () => {
    const { n, general } = await server('widget')
    await api('PATCH', `/servers/${n}`, { public_read: true }, alice.token)
    await api(
      'PUT',
      `/servers/${n}/onboarding`,
      {
        enabled: true,
        rules: { items: [{ id: 'kind', text: 'Be kind' }] },
        questions: [
          {
            id: 'topic',
            title: 'Pick a subject',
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
      alice.token
    )
    // Serve only the embedding page from a second origin. The iframe and its requests use
    // the real instance and the widget's configured allowlist.
    let src = ''
    const host = createServer((_request, response) => {
      response.setHeader('Content-Type', 'text/html')
      response.end(`<iframe width="390" height="760" src="${src}"></iframe>`)
    })
    host.listen(0, '127.0.0.1')
    await once(host, 'listening')
    try {
      const address = host.address()
      must(!!address && typeof address !== 'string', 'the third-party host is running')
      const hostName = new URL(BASE).hostname === 'localhost' ? '127.0.0.1' : 'localhost'
      const parent = `http://${hostName}:${address.port}`
      const widget = await api(
        'POST',
        `/servers/${n}/widgets`,
        {
          channel_id: general,
          mode: 'public_chat',
          enabled: true,
          composer: true,
          origins: [parent],
        },
        alice.token
      )
      const page = await browser.newPage({ serviceWorkers: 'block' })
      page.on('pageerror', e => errors.push(e.message))
      src = new URL(`/widget/?id=${widget.id}`, BASE).href
      await page.goto(parent + '/')
      const frame = page.frameLocator('iframe')
      await frame.getByRole('button', { name: 'Sign in', exact: true }).click()
      await frame.getByLabel('Username').fill(bob.username)
      await frame.getByLabel('Password').fill(PASSWORD)
      await frame.getByRole('button', { name: 'Sign in to widget' }).click()
      await frame.getByRole('button', { name: 'Quick join' }).click()
      const steps = frame.locator('[data-widget-steps]')
      const join = steps.getByRole('button', { name: 'Join server' })
      must(await join.isDisabled(), 'joining requires answers')
      await steps.getByRole('checkbox', { name: /read the rules and agree/ }).check()
      must(await join.isDisabled(), 'agreement alone is insufficient')
      await steps.getByRole('radio', { name: 'Art' }).check()
      await looked(page, 'widget-join')
      await join.click()
      must(
        await until(async () => {
          const { me } = await api('GET', `/servers/${n}/onboarding`, undefined, bob.token)
          return me?.state === 'in' && me.answers.topic.includes('art')
        }),
        'the widget submitted the answers and admitted the member'
      )
      await close(page)
    } finally {
      host.close()
    }
  },

  leaderboard: async () => {
    const { n, general } = await server('levels', bob)
    await automation(n, {
      name: 'Levels',
      trigger: { type: 'message_sent', channels: 'all' },
      actions: [{ aid: 'earn', type: 'counter_add', name: 'xp', amount: { fixed: 25 } }],
    })
    const page = await at(bob, 'desktop', 'dark', n, general)
    await send(page, 'Hello everyone')
    const ranked = async () =>
      (await api('GET', `/servers/${n}/leaderboard`, undefined, alice.token)).entries
    must(await until(async () => (await ranked())[0]?.username === bob.username), 'Bob earned XP')
    await page
      .locator(`[data-server-rail] [aria-label*="${n}"]:visible`)
      .first()
      .click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Leaderboard', exact: true }).click()
    const dialog = page.getByRole('dialog', { name: 'Leaderboard' })
    const board = dialog.getByRole('list', { name: 'Ranked members' })
    must(await sees(board, '25 XP'), 'the leaderboard shows the earned XP')
    const hide = dialog.getByRole('checkbox', { name: 'Hide me' })
    await hide.click()
    must(await sees(dialog, 'Only you see this rank'), 'own rank remains visible')
    must(!(await ranked()).length, 'the owner can no longer see Bob')
    await looked(page, 'leaderboard-desktop-dark')
    await hide.click()
    must(await sees(board, '25 XP'), 'showing the rank again')
    await close(page)
  },

  safety: async () => {
    const { n, general } = await server('safety', carol)
    const mod = await role(n, 'Channel managers', 1)
    await api(
      'POST',
      `/servers/${n}/roles/${mod.id}/assign`,
      { username: carol.username },
      alice.token
    )
    await automation(n, {
      name: 'Staff safety',
      options: { locked: true },
      trigger: { type: 'staff_action_rate', actions: ['channel_delete'], count: 1, minutes: 2 },
      actions: [{ aid: 'hold', type: 'quarantine', reason: 'Too many actions' }],
    })
    for (const name of ['one', 'two']) {
      const channel = await api('POST', `/servers/${n}/channels`, { name }, alice.token)
      await api('DELETE', `/channels/${channel.id}`, undefined, carol.token)
    }
    const owner = await at(alice, 'desktop', 'light', n, general)
    await serverSettings(owner, 'onboarding')
    const row = owner.locator(`[data-waiting="${carol.username}"]:visible`).first()
    await row.waitFor({ timeout: 60000 })
    await looked(owner, 'staff-safety-desktop-light')
    await row.getByRole('button', { name: 'Restore', exact: true }).click()
    must(
      await until(async () => {
        const [member] = await api(
          'GET',
          `/servers/${n}/members?usernames=${carol.username}`,
          undefined,
          alice.token
        )
        return member?.role_ids.includes(mod.id)
      }),
      'restore returned the saved role'
    )
    await row.waitFor({ state: 'hidden' })
    await close(owner)
  },

  filters: async () => {
    const { n, general } = await server('filters', bob)
    const log = await api('POST', `/servers/${n}/channels`, { name: 'mod-log' }, alice.token)
    await automation(n, {
      name: 'No ads',
      trigger: { type: 'message_sent', channels: 'all', guard: true },
      conditions: [{ type: 'keywords', list: ['nitro'] }],
      actions: [{ aid: 'b', type: 'block', message: 'No ads here, please.' }],
    })
    await automation(n, {
      name: 'Plans',
      trigger: { type: 'message_sent', channels: { only: [{ channel: general }] } },
      conditions: [{ type: 'keywords', list: ['plan'] }],
      actions: [{ aid: 'l', type: 'log', channel: log.id, content: 'text' }],
    })
    const page = await at(bob, 'phone', 'light', n, general)
    await send(page, 'get free nitro here')
    must(await sees(page, 'No ads here, please.'), 'the rule message')
    must(await sees(page, 'Blocked by a server rule'), 'the blocked row')
    for (const label of ['Edit', 'Copy', 'Delete'])
      must(
        (await page.getByRole('button', { name: label, exact: true }).count()) > 0,
        `the blocked row offers ${label}`
      )
    await looked(page, 'filters-blocked-phone-light')
    await page.getByRole('button', { name: 'Edit', exact: true }).first().click()
    must(
      await until(async () => (await composer(page).inputValue()).includes('free nitro')),
      'Edit puts the text back'
    )
    await send(page, 'the plan for Friday')
    must(
      await until(async () =>
        (await messages(general, alice.token)).some(m => m.content === 'the plan for Friday')
      ),
      'the message is sent'
    )
    await close(page)
    const owner = await at(alice, 'desktop', 'dark', n, log.id)
    must(await sees(owner, 'the plan for Friday', 60000), 'the log card quotes the message')
    await looked(owner, 'filters-log-desktop-dark')
    await close(owner)
  },

  giveaway: async () => {
    const { n, general } = await server('giveaway', bob, carol)
    const endsAt = Math.floor(Date.now() / 1000) + 3600
    const made = await automation(n, {
      name: 'Giveaway',
      trigger: { type: 'component', panel: 'giveaway' },
      actions: [{ aid: 'draw', type: 'post_giveaway' }],
      kit: { kit: 'giveaway', prize: 'A scarf', winners: 1, ends_at: endsAt, channel: general },
    })
    await api('POST', `/servers/${n}/automations/${made.id}/post`, {}, alice.token)
    const page = await at(bob, 'phone', 'dark', n, general)
    const card = page.locator('[data-giveaway]:visible').first()
    await card.waitFor({ timeout: 60000 })
    const button = (inCard: Locator, name: string) =>
      inCard.getByRole('button', { name, exact: true })
    const post = (await messages(general, alice.token)).find(m => m.content.includes('A scarf'))
    must(!!post, 'giveaway post exists')
    const state = () => api('GET', `/messages/${post.id}/giveaway`, undefined, bob.token)
    must(!(await button(card, 'End now').count()), 'members cannot end the draw')
    await button(card, 'Enter').click()
    await button(card, 'Leave').waitFor()
    must((await state()).entered, 'Bob entered')
    await button(card, 'Leave').click()
    await button(card, 'Enter').waitFor()
    must(!(await state()).entered, 'Bob withdrew')
    await button(card, 'Enter').click()
    await button(card, 'Leave').waitFor()
    await api('POST', `/messages/${post.id}/components/giveaway_enter`, { values: [] }, carol.token)
    must((await state()).count === 2, 'both entrants were counted')
    await looked(page, 'giveaway-phone-dark')

    const owner = await at(alice, 'desktop', 'light', n, general)
    const ownerCard = owner.locator('[data-giveaway]:visible').first()
    const draw = async (round: number) => {
      await button(ownerCard, round === 1 ? 'End now' : 'Reroll').click()
      must(await until(async () => (await state()).round === round), `draw ${round} ran`)
      const result = await state()
      must(result.closed && /^[a-f0-9]{64}$/.test(result.seed), 'draw closed with a seed')
      const [winner] = result.winners
      must(
        result.winners.length === 1 && [bob.username, carol.username].includes(winner),
        'one of the two entrants won'
      )
      for (const row of [ownerCard, card]) {
        must(await sees(row, `Draw ${round}`), `draw ${round} reached the original card`)
        must(await sees(row, winner), 'card shows the winner')
        must((await row.locator('code').textContent()) === result.seed, 'card shows the draw seed')
      }
      must(!(await button(card, 'Reroll').count()), 'members cannot reroll')
      return winner
    }
    const winner = await draw(1)
    must((await draw(2)) !== winner, 'reroll excluded the first winner')
    await looked(owner, 'giveaway-owner-desktop-light')
    await close(page)
    await close(owner)
  },

  'private-replies': async () => {
    const { n, general } = await server('replies', bob)
    const text = 'This reply is for the sender alone'
    await automation(n, {
      name: 'Personal greeting',
      trigger: { type: 'message_sent', channels: 'all' },
      conditions: [{ type: 'keywords', list: ['greeting'] }],
      actions: [{ aid: 'note', type: 'notify', text }],
    })
    const owner = await at(alice, 'desktop', 'dark', n, general)
    const sender = await at(bob, 'phone', 'light', n, general)
    const reply = sender.locator('[data-message-list] [data-only-you]').filter({ hasText: text })
    const ready = async (page: Page) => {
      await composer(page).waitFor()
      await page.locator('[title="Live"]:visible').first().waitFor()
    }
    const send = (content: string) =>
      api('POST', `/channels/${general}/messages`, { content }, bob.token)
    await Promise.all([ready(owner), ready(sender)])
    const before = await send('A greeting')
    await reply.waitFor()
    await reply.getByText('Only you can see this', { exact: true }).waitFor()
    const created = Date.parse((await reply.locator('time').getAttribute('datetime'))!)
    must(await until(async () => Date.now() >= created + 1000), 'next second')
    const after = await send('Another post')
    await owner.locator(`[data-mid="${after.id}"]`).waitFor()
    await sender.locator(`[data-mid="${after.id}"]`).waitFor()
    const ordered = await reply.evaluate(
      (el, [first, last]) => {
        const row = (id: number) => document.querySelector(`[data-mid="${id}"]`)!
        return (
          !!(row(first).compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING) &&
          !!(row(last).compareDocumentPosition(el) & Node.DOCUMENT_POSITION_PRECEDING)
        )
      },
      [before.id, after.id]
    )
    must(ordered, 'the private reply stays between its trigger and newer posts')
    must(!(await owner.getByText(text).count()), 'the server owner cannot see the private reply')
    await looked(sender, 'private-reply-phone-light')
    const dismissed = () =>
      sender.waitForResponse(
        r => r.url().endsWith('/me/notices/seen') && r.request().method() === 'POST' && r.ok()
      )
    const saved = dismissed()
    await reply.getByRole('button', { name: 'Dismiss', exact: true }).tap()
    await saved
    await reply.waitFor({ state: 'detached' })
    await sender.reload({ waitUntil: 'domcontentloaded' })
    await sender.locator(`[data-mid="${after.id}"]`).waitFor()
    await ready(sender)
    await send('Another greeting')
    await reply.waitFor()
    const removed = dismissed()
    await reply.press('Delete')
    await removed
    await reply.waitFor({ state: 'detached' })
    must(
      (await messages(general, bob.token)).some(m => m.id === before.id),
      'dismiss kept the post'
    )
    must(!(await owner.getByText(text).count()), 'the second reply stayed private')
    await close(sender)
    await close(owner)
  },
  'role-panel': async () => {
    const { n, general } = await server('panel', bob)
    const fans = await role(n, 'Fans')
    const players = await role(n, 'Players')
    const made = await automation(n, {
      name: 'Roles',
      trigger: { type: 'component', panel: 'roles' },
      actions: [{ aid: 'p', type: 'post_panel', channel: general, text: 'Pick your side' }],
      kit: {
        kit: 'role_panel',
        mode: { kind: 'unique' },
        roles: [
          { role: fans.id, label: 'Fans' },
          { role: players.id, label: 'Players' },
        ],
        style: 'buttons',
      },
    })
    await api('POST', `/servers/${n}/automations/${made.id}/post`, {}, alice.token)
    const page = await at(bob, 'phone', 'dark', n, general)
    const button = (name: string) => page.getByRole('button', { name, exact: true }).first()
    await button('Fans').waitFor({ timeout: 60000 })
    await button('Fans').click()
    must(
      await until(async () => (await button('Fans').getAttribute('aria-pressed')) === 'true'),
      'Fans held'
    )
    must(await sees(page, 'Only you can see this'), 'the answer shows only to bob')
    await button('Players').click()
    must(
      await until(
        async () =>
          (await button('Players').getAttribute('aria-pressed')) === 'true' &&
          (await button('Fans').getAttribute('aria-pressed')) === 'false'
      ),
      'one pick swaps the other'
    )
    await looked(page, 'role-panel-phone-dark')
    await close(page)
  },

  command: async () => {
    const { n, general } = await server('cmds', bob, carol)
    await automation(n, {
      name: 'Thanks',
      trigger: {
        type: 'command',
        name: 'thanks',
        description: 'Thank someone',
        args: [{ name: 'who', type: 'member', required: true }],
      },
      actions: [
        { aid: 'n', type: 'notify', text: 'Thanks sent to {args.who}' },
        { aid: 'p', type: 'send_message', channel: 'here', text: 'Thanks {args.who}!' },
      ],
    })
    const page = await at(bob, 'desktop', 'light', n, general)
    await composer(page).waitFor({ timeout: 60000 })
    await page.keyboard.press('Control+k')
    await page.locator('[data-palette-input]:visible').first().fill('thanks')
    const item = page.locator('[data-palette-item$=".thanks"]:visible').first()
    await item.waitFor()
    await looked(page, 'command-palette-desktop-light')
    await item.click()
    const arg = page.getByRole('textbox', { name: 'Username' })
    await arg.fill(carol.username)
    await arg.press('Enter')
    must(await sees(page, 'Thanks sent to'), 'the answer shows')
    must(
      await until(async () =>
        (await messages(general, bob.token)).some(
          m => plain(m.content) === `Thanks ${carol.username}!`
        )
      ),
      'the command posts'
    )
    await looked(page, 'command-answer-desktop-light')
    await page.locator('[data-palette-input]:visible').first().fill('Command log')
    await page.locator('[data-palette-item$="command_log.open"]:visible').first().click()
    const settings = page.getByRole('dialog', { name: 'Settings' })
    await settings.waitFor()
    const log = settings.getByLabel('Search the command log')
    await log.fill('thanks')
    const entry = settings.getByRole('button', { name: /thanks/i }).first()
    await entry.waitFor()
    await settings.getByRole('radio', { name: 'Errors', exact: true }).click()
    must(await sees(settings, 'No matching entries.'), 'the success is filtered out of errors')
    await settings.getByRole('radio', { name: 'Replies', exact: true }).click()
    await entry.click()
    must(await sees(settings, 'Thanks sent to'), 'the local reply was recorded')
    await settings.getByRole('button', { name: 'Run again' }).waitFor()
    await looked(page, 'command-log-desktop-light')
    const [file] = await Promise.all([
      page.waitForEvent('download'),
      settings.getByRole('button', { name: 'Export JSON' }).click(),
    ])
    const saved = JSON.parse(await readFile(await file.path(), 'utf8'))
    await file.delete()
    must(
      saved.entries.some(
        (row: { via: string; title: string }) => row.via === 'server' && row.title === 'thanks'
      ),
      'the exported log contains the server command'
    )
    await settings.getByRole('button', { name: 'Clear all' }).click()
    await page
      .getByRole('dialog', { name: 'Clear command log?' })
      .getByRole('button', { name: 'Clear all' })
      .click()
    must(await sees(settings, 'No commands recorded.'), 'the cleared log is empty')
    await close(page)
  },

  tickets: async () => {
    const { n, general } = await server('desk', bob, carol)
    const staff = await role(n, 'Helpers')
    await api(
      'POST',
      `/servers/${n}/roles/${staff.id}/assign`,
      { username: carol.username },
      alice.token
    )
    const support = await api('POST', `/servers/${n}/categories`, { name: 'Support' }, alice.token)
    await automation(n, {
      name: 'Tickets',
      trigger: { type: 'component', panel: 'tickets' },
      actions: [{ aid: 't', type: 'open_ticket' }],
      kit: {
        kit: 'tickets',
        category: support.id,
        staff_roles: [staff.id],
        name: 'ticket-{count}',
        max_open_per_member: 3,
        intro: 'We will help you here.',
        close_after_days: 30,
      },
    })
    await automation(n, {
      name: 'Panel',
      trigger: { type: 'message_sent', channels: { only: [{ channel: general }] } },
      conditions: [{ type: 'keywords', list: ['panel'] }],
      actions: [
        {
          aid: 'p',
          type: 'send_message',
          channel: { channel: general },
          text: 'Need help?',
          components: [[{ type: 'button', cid: 'tickets', label: 'Open a ticket', do: 'run' }]],
        },
      ],
    })
    await api('POST', `/channels/${general}/messages`, { content: 'panel please' }, alice.token)
    const opener = await at(bob, 'phone', 'light', n, general)
    const open = opener.getByRole('button', { name: 'Open a ticket' }).first()
    await open.waitFor({ timeout: 60000 })
    await open.click()
    let ticket = 0
    must(
      await until(async () => {
        const sv = await api('GET', `/servers/${n}`, undefined, alice.token)
        ticket = sv.channels.find((c: { name: string }) => c.name === 'ticket-0001')?.id ?? 0
        return ticket > 0
      }),
      'the ticket channel is made'
    )
    await opener.goto(`${BASE}/s/${n}/${ticket}/`, { waitUntil: 'domcontentloaded' })
    must(await sees(opener, 'We will help you here.', 60000), 'the intro')
    await looked(opener, 'tickets-opener-phone-light')
    await close(opener)

    const page = await at(carol, 'desktop', 'dark', n, ticket)
    const bar = page.locator('[data-ticket-bar]:visible').first()
    await bar.waitFor({ timeout: 60000 })
    const state = async () =>
      (await api('GET', `/channels/${ticket}/ticket`, undefined, carol.token)).ticket
    await bar.getByRole('button', { name: 'Claim', exact: true }).click()
    must(await until(async () => (await state()).claimed_by === carol.username), 'claimed')
    await bar.getByRole('button', { name: 'Close', exact: true }).click()
    await page
      .getByRole('dialog', { name: 'Close ticket' })
      .getByRole('button', { name: 'Close ticket' })
      .click()
    must(await until(async () => (await state()).status === 'closed'), 'closed')
    await bar.getByRole('button', { name: 'Reopen', exact: true }).click()
    must(await until(async () => (await state()).status === 'open'), 'reopened')
    await looked(page, 'tickets-staff-desktop-dark')
    await close(page)
    const owner = await at(alice, 'phone', 'dark', n, general)
    await serverSettings(owner, 'tickets')
    must(await sees(owner, 'ticket-0001'), 'the tickets list')
    await looked(owner, 'tickets-list-phone-dark')
    await close(owner)
  },

  letters: async () => {
    const { n, general } = await server('letters', bob)
    const subject = 'Garden plans ' + RUN
    const question = 'Could you bring the seedlings?'
    const answer = 'I will bring them tomorrow.'
    const open = async (user: User, size: Size) => {
      const page = await at(user, size, size === 'phone' ? 'light' : 'dark', n, general)
      await composer(page).waitFor()
      await page.locator('[data-inbox-button]:visible').first().click()
      const panel = page.getByRole('dialog', { name: 'Inbox', exact: true })
      await panel.getByRole('tab', { name: 'Letters' }).click()
      const click = (name: string) => panel.getByRole('button', { name, exact: true }).click()
      const field = (name: string) =>
        panel.getByRole(name === 'To' ? 'combobox' : 'textbox', { name, exact: true })
      const folder = async (name: string) => {
        const rail = panel.getByRole('navigation', { name: 'Letter folders' })
        if (await rail.isVisible()) {
          await rail.getByText(name, { exact: true }).click()
          return
        }
        await panel.getByRole('button', { name: /choose folder/i }).click()
        const picker = page.getByRole('dialog', { name: 'Letter folders' })
        await picker.getByText(name, { exact: true }).click()
        await picker.waitFor({ state: 'hidden' })
      }
      const row = panel.getByText(subject, { exact: true })
      const read = (text: string) =>
        panel.getByRole('article').getByText(text, { exact: true }).waitFor()
      return { page, panel, click, field, row, read, folder }
    }
    const sender = await open(alice, 'desktop')
    await sender.click('New letter')
    await sender.field('To').fill(bob.username)
    await sender.field('Subject').fill(subject)
    await sender.field('Message').fill(question)
    await sender.click('Send')
    await sender.panel.getByText('Letter sent.', { exact: true }).waitFor()
    await sender.folder('Sent')
    await sender.row.waitFor()
    await looked(sender.page, 'letters-sent-desktop')

    const recipient = await open(bob, 'phone')
    await recipient.row.click()
    await recipient.read(question)
    await looked(recipient.page, 'letters-received-phone')
    await recipient.click('Reply')
    must((await recipient.field('To').inputValue()) === alice.username, 'reply names the author')
    await recipient.field('Message').fill(answer)
    await recipient.click('Send')
    await recipient.panel.getByText('Reply sent.', { exact: true }).waitFor()
    await recipient.row.click()
    await recipient.read(answer)
    await recipient.click('More letter actions')
    const actions = recipient.page.getByRole('dialog', { name: 'More letter actions' })
    await actions.getByRole('button', { name: 'Close actions' }).click()
    await actions.waitFor({ state: 'hidden' })
    await recipient.click('Archive')
    await recipient.panel.getByText('Letter archived.', { exact: true }).waitFor()
    await recipient.row.waitFor({ state: 'hidden' })
    await recipient.folder('Archive')
    await recipient.row.click()
    await recipient.read(question)
    await recipient.read(answer)
    await looked(recipient.page, 'letters-archive-phone')

    // Archiving one copy leaves the other person's inbox intact.
    await sender.folder('Inbox')
    await sender.row.click()
    await sender.read(answer)
    await looked(sender.page, 'letters-reply-desktop')
    await close(recipient.page)
    await close(sender.page)
  },

  reminders: async () => {
    const { n, general } = await server('remind', bob)
    await api(
      'POST',
      `/channels/${general}/messages`,
      { content: 'Read the release notes' },
      alice.token
    )
    const page = await at(bob, 'desktop', 'dark', n, general)
    const row = page.locator('[data-row]').filter({ hasText: 'Read the release notes' }).first()
    await row.waitFor({ timeout: 60000 })
    await row.click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Remind me' }).click()
    const when = page
      .getByRole('menuitem', { name: 'In 20 minutes' })
      .or(page.getByRole('option', { name: 'In 20 minutes' }))
      .first()
    await when.click()
    await page.getByRole('textbox', { name: 'Note (optional)' }).press('Enter')
    must(await sees(page, "I'll remind you in 20 minutes"), 'told when')
    await close(page)
    const phone = await at(bob, 'phone', 'light', n, general)
    await composer(phone).waitFor({ timeout: 60000 })
    await phone
      .getByRole('link', { name: 'Inbox' })
      .or(phone.getByRole('button', { name: 'Inbox' }))
      .first()
      .click()
    await phone.getByRole('tab', { name: 'Reminders' }).click()
    const list = phone.locator('[data-reminders]:visible').first()
    must(
      await until(async () => (await list.locator('[data-reminder-row]').count()) > 0),
      'the inbox lists it'
    )
    await looked(phone, 'reminders-inbox-phone-light')
    await close(phone)
  },

  p2p: async () => {
    const A = await signIn(alice, 'desktop', 'light')
    const B = await signIn(bob, 'phone', 'dark')
    await turnOnP2p(A, 'Alice')
    await turnOnP2p(B, 'Bob')
    const name = 'Glade' + RUN
    await p2pRoom(A, B, name)
    await A.locator(`[aria-label*="${name}"]:visible`).first().click({ button: 'right' })
    await A.getByRole('menuitem', { name: 'Server Settings' }).click()
    await A.locator('[data-settings-section="automations"]:visible').first().click()
    const section = A.locator('[data-automations-section]:visible').first()
    await section.getByRole('button', { name: 'New', exact: true }).click()
    const b = A.locator('[data-automation-builder]:visible').first()
    await b.getByRole('textbox', { name: 'Name', exact: true }).fill('Help')
    const condition = b.getByRole('combobox', { name: 'Add condition' })
    must(await until(async () => !(await condition.isDisabled())), 'the builder is ready')
    await condition.selectOption('keywords')
    const words = b.getByRole('textbox', { name: /^Words/ })
    await words.fill('help')
    await words.blur()
    await b.getByRole('combobox', { name: 'Add action' }).selectOption('alert')
    await b
      .getByRole('combobox', { name: 'In', exact: true })
      .last()
      .selectOption({ label: '#general' })
    await b.getByRole('textbox', { name: 'Text', exact: true }).last().fill('Someone asks for help')
    await looked(A, 'p2p-builder-desktop-light')
    await b.getByRole('button', { name: 'Save', exact: true }).click()
    must(
      await until(
        async () =>
          (await section.locator('[data-automation-row]').filter({ hasText: 'Help' }).count()) > 0
      ),
      'listed'
    )
    await A.keyboard.press('Escape')
    await B.locator('textarea[data-composer="p2p"]:visible').first().fill('help me please')
    await B.keyboard.press('Enter')
    must(await sees(B, 'Someone asks for help', 90000), "Alice's device posts the alert")
    await looked(B, 'p2p-alert-phone-dark')
    await close(A)
    await close(B)
  },
}

// Look past the application's decrypting database handle at the two messages in this fresh
// context. A device record starts with the record marker and version 2.
async function sealedMessages(page: Page, expected = 2) {
  return page.evaluate(async count => {
    const db = (await indexedDB.databases()).find(d => d.name?.startsWith('rchat-p2p:'))
    if (!db?.name) return false
    return new Promise<boolean>((resolve, reject) => {
      const open = indexedDB.open(db.name!)
      open.onerror = () => reject(open.error)
      open.onsuccess = () => {
        const rows = open.result.transaction('events').objectStore('events').getAll()
        open.result.close()
        rows.onerror = () => reject(rows.error)
        rows.onsuccess = () => {
          const messages = rows.result.filter(row => row.type === 'msg')
          resolve(
            messages.length === count &&
              messages.every(
                ({ wire }) => wire instanceof Uint8Array && wire[0] === 0x52 && wire[1] === 2
              )
          )
        }
      }
    })
  }, expected)
}

async function typeIn(field: Locator, text: string) {
  await field.click()
  await field.page().keyboard.press('Control+a')
  await field.page().keyboard.press('Delete')
  await field.pressSequentially(text)
}

async function openP2p(page: Page, ready: Locator) {
  const rail = page.locator('[aria-label="Peer-to-peer"]:visible').first()
  const opened = await until(
    async () => {
      if (await ready.first().isVisible()) return true
      const menu = page.locator('[aria-label="Menu"]:visible').first()
      if (!(await rail.count()) && (await menu.count())) await menu.click()
      if ((await rail.count()) && (await rail.getAttribute('aria-pressed')) !== 'true')
        await rail.click()
      return false
    },
    60000,
    700
  )
  must(opened, 'the P2P view opens')
}

async function turnOnP2p(page: Page, name: string) {
  const off = page.getByRole('button', { name: 'Turn on P2P' })
  await openP2p(page, off)
  await off.first().click()
  await page.getByRole('button', { name: 'I trust this app', exact: true }).click()
  await typeIn(page.getByRole('textbox', { name: 'Identity name', exact: true }), name)
  await page.getByRole('button', { name: 'Continue', exact: true }).click()
  await page.getByRole('button', { name: 'Create without a recovery phrase', exact: true }).click()
  await openP2p(page, page.locator('[data-p2p-status]'))
  must(
    await until(async () => (await page.locator('[data-p2p-status="online"]').count()) > 0, 60000),
    `${name} comes online`
  )
}

async function createP2pRoom(A: Page, name: string) {
  await A.locator('[aria-label="Create or join a P2P server"]:visible').first().click()
  await typeIn(A.getByRole('textbox', { name: 'Server name' }), name)
  await A.getByRole('dialog').getByRole('button', { name: 'Create', exact: true }).click()
  await A.getByRole('dialog', { name: 'P2P server' }).waitFor({ state: 'hidden' })
}

// A makes a P2P server and B joins it with its invite code.
async function p2pRoom(A: Page, B: Page, name: string) {
  await createP2pRoom(A, name)
  await A.locator(`[aria-label*="${name}"]:visible`).first().click({ button: 'right' })
  await A.getByRole('menuitem', { name: 'Invite People' }).click()
  const field = A.getByRole('dialog', { name: 'Invite people' }).locator('textarea[data-p2p-code]')
  await field.waitFor()
  const code = await field.inputValue()
  await A.keyboard.press('Escape')
  await B.locator('[aria-label="Create or join a P2P server"]:visible').first().click()
  await B.getByRole('tab', { name: 'Join with a code' }).click()
  await typeIn(B.getByRole('textbox', { name: 'Invite code' }), code)
  await B.getByRole('button', { name: 'Join', exact: true }).click()
  await B.getByRole('dialog', { name: 'P2P server' }).waitFor({ state: 'hidden', timeout: 60000 })
  must(
    await until(
      async () => (await B.locator('textarea[data-composer="p2p"]:visible').count()) > 0,
      60000
    ),
    'B gets into the P2P server'
  )
}

await register('site')
const alice = await register('alice')
const carol = await register('carol')
const bob = await register('bob')
const browser = FIREFOX
  ? await firefox.launch({
      firefoxUserPrefs: ONLY.includes('p2p_call')
        ? {
            'media.navigator.streams.fake': true,
            'media.navigator.permission.disabled': true,
          }
        : {},
    })
  : await chromium.launch({
      args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream'],
    })
let failed = 0
try {
  for (const [name, run] of Object.entries(CHECKS)) {
    if (name === 'p2p_content' && !ONLY.includes(name)) continue
    if (name === 'p2p_storage' && !ONLY.includes(name)) continue
    if (name === 'p2p_move' && !ONLY.includes(name)) continue
    if (name === 'p2p_tabs' && !ONLY.includes(name)) continue
    if (name === 'p2p_call' && !ONLY.includes(name)) continue
    if (ONLY.length && !ONLY.includes(name)) continue
    const before = errors.length
    try {
      await run()
      const thrown = errors.slice(before)
      if (thrown.length) throw new Error(`page errors:\n${thrown.join('\n')}`)
      console.log(`ok   ${name}`)
    } catch (e) {
      failed++
      console.log(`FAIL ${name}: ${String(e).trim().split('\n').slice(0, 6).join('\n')}`)
      const pages = browser.contexts().flatMap(ctx => ctx.pages())
      if (SHOTS)
        for (const [i, page] of pages.entries())
          await page.screenshot({ path: join(SHOTS, `community-${name}-failed-${i}.png`) })
      for (const ctx of browser.contexts()) await ctx.close()
    }
  }
} finally {
  await browser.close()
}
console.log(failed ? `${failed} community checks failed` : 'Community checks passed.')
process.exit(failed ? 1 : 0)

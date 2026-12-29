// With the hosted frontend on RCHAT_WEB_PORT and a built RCHAT_SERVER, run
// bun scripts/channel_feed_browser.ts. Add --setup-only to check the fixture before the UI build.
// Each frame gets its own local API, SQLite database and browser context.
import assert from 'node:assert/strict'
import { chromium, type Browser, type Locator, type Page, type Request } from 'playwright-core'
import type {
  Channel,
  CreatedServer,
  Follow,
  Message,
  Published,
  ReadBatchReq,
  ReadReq,
  Unreads,
} from '../apps/web/app/lib/api/gen'
import { apiTail } from '../apps/web/app/lib/api_version'
import { openAccountMenu } from './browser_account'
import { requestBody } from './browser_api'
import { withSite, type Site } from './identity/instance'

const setupOnly = process.argv.includes('--setup-only')

async function seed({ api, register }: Site) {
  const author = await register('gardenwriter')
  const reader = await register('gardenreader')
  const server = (name: string, password?: string) =>
    api<CreatedServer>('/servers', 'POST', author, { name, password, public_read: false })
  const garden = await server('garden')
  const town = await server('town')
  const privateSite = await server('archives', crypto.randomUUID())
  for (const place of [garden, town])
    await api('/servers/' + place.name + '/join', 'POST', reader, {})

  const channel = (place: CreatedServer, name: string, restricted = false) =>
    api<Channel>('/servers/' + place.name + '/channels', 'POST', author, {
      name,
      restrict_view: restricted,
    })
  const chat = await channel(garden, 'workshop')
  const news = await channel(garden, 'bulletins')
  const relay = await channel(town, 'notices')
  const hidden = await channel(garden, 'staff', true)
  const voice = await api<Channel>('/servers/' + garden.name + '/channels', 'POST', author, {
    name: 'lounge',
    kind: 'voice',
  })
  const other = await channel(privateSite, 'dispatch')
  const source = await api<Channel>('/channels/' + news.id, 'PATCH', author, {
    announcement: true,
  })
  assert(source.announcement)
  const follow = await api<Follow>('/channels/' + news.id + '/follow', 'POST', author, {
    channel_id: relay.id,
  })
  assert.equal(follow.channel_id, relay.id)
  const post = (room: Channel, content: string) =>
    api<Message>('/channels/' + room.id + '/messages', 'POST', author, { content })
  const message = await post(chat, 'The blue wheelbarrow is ready')
  const announcement = await post(news, 'Seed exchange on Saturday')
  const publication = await api<Published>(
    '/messages/' + announcement.id + '/publish',
    'POST',
    author
  )
  assert.equal(publication.followers, 1)
  for (const room of [hidden, other]) {
    await post(room, 'Private delivery for ' + room.name)
    await api('/channels/' + room.id + '/messages', 'GET', reader, undefined, 404)
  }

  const history = (room: Channel) =>
    api<Message[]>('/channels/' + room.id + '/messages', 'GET', reader)
  assert((await history(news)).some(m => m.id === announcement.id && m.published_at))
  const deadline = Date.now() + 20_000
  let mirror: Message | undefined
  while (!mirror && Date.now() < deadline) {
    mirror = (await history(relay)).find(m => m.follow?.source_id === announcement.id)
    if (!mirror) await Bun.sleep(150)
  }
  assert(mirror, 'Follow worker must deliver the published message')
  assert.notEqual(mirror.id, announcement.id)
  assert.equal(mirror.content, announcement.content)
  assert.equal(mirror.follow?.follow_id, follow.id)
  const visible = [message, announcement, mirror]
  const unread = async () => {
    const { items } = await api<Unreads>('/unreads?all=true', 'GET', reader)
    return visible.map(m => {
      const row = items.find(item => item.scope === 'c' + m.channel_id)
      assert(row && row.latest >= m.id && row.last_read < m.id, 'Expected unread message ' + m.id)
      return row.last_read
    })
  }
  const before = await unread()
  console.log(
    'Seeded ordinary, published and followed messages',
    visible.map(m => m.id)
  )
  return {
    author,
    reader,
    garden,
    town,
    privateSite,
    chat,
    news,
    relay,
    hidden,
    voice,
    visible,
    unread,
    before,
  }
}

async function openFeed(page: Page, mobile: boolean) {
  const trigger = mobile
    ? page.getByRole('tab', { name: 'Feed', exact: true })
    : page.locator('[data-rail="feed"]:visible')
  await trigger.first().click()
  const feed = page.getByRole('region', { name: 'News feed' })
  await feed.getByRole('combobox', { name: 'Timeline', exact: true }).waitFor()
  return feed
}

type Fixture = Awaited<ReturnType<typeof seed>>

function historyChannel(request: Request) {
  if (request.method() !== 'GET') return
  const path = apiTail(new URL(request.url()).pathname)
  const match = path && /^\/channels\/(\d+)\/messages$/.exec(path)
  if (match) return Number(match[1])
}

async function checkChannels(
  page: Page,
  feed: Locator,
  data: Fixture,
  site: Site,
  mobile: boolean
) {
  const { garden, town, privateSite, chat, news, relay, hidden, visible } = data
  const [message, announcement, mirror] = visible
  const history: number[] = []
  const marks: string[] = []
  function observe(request: Request) {
    const id = historyChannel(request)
    if (id) history.push(id)
    if (request.method() !== 'POST') return
    const path = apiTail(new URL(request.url()).pathname)
    if (path === '/read' || path === '/read/batch') {
      const body = requestBody<ReadReq | ReadBatchReq>(request)
      marks.push(...('scope' in body ? [body.scope] : body.scopes))
    }
  }
  const article = (m: Message) => feed.locator('article[data-feed-message="' + m.id + '"]')
  const shows = async (...rows: Message[]) => {
    await page.waitForFunction(
      ids => {
        const cards = document.querySelectorAll('article[data-feed-message]')
        const actual = Array.from(cards, el => Number(el.getAttribute('data-feed-message')))
        return actual.length === ids.length && ids.every(id => actual.includes(id))
      },
      rows.map(m => m.id)
    )
    for (const m of rows) await article(m).getByText(m.content, { exact: true }).waitFor()
  }

  page.on('request', observe)
  const timeline = feed.getByRole('combobox', { name: 'Timeline', exact: true })
  await timeline.selectOption('channels')
  const choose = feed.getByRole('button', { name: 'Choose channels', exact: true })
  const picker = page.getByRole('dialog', { name: 'Choose channels' })
  const server = picker.getByRole('combobox', { name: 'Server', exact: true })
  const check = (room: Channel) =>
    picker.getByRole('checkbox', { name: '#' + room.name, exact: true })
  const done = picker.getByRole('button', { name: 'Done', exact: true })
  await choose.click()
  await server.selectOption(garden.name)
  await check(chat).waitFor()
  assert.equal(await server.locator('option[value="' + privateSite.name + '"]').count(), 0)
  assert.equal(await check(hidden).count(), 0)
  assert.equal(await check(data.voice).count(), 0)
  assert.deepEqual(history, [], 'Opening the picker must not fetch message histories')

  await check(chat).check()
  await done.click()
  await shows(message)
  assert.deepEqual(history, [chat.id], 'One chosen channel needs one history request')

  await choose.click()
  await server.selectOption(garden.name)
  await picker.getByRole('textbox', { name: 'Search channels' }).fill('#' + news.name)
  await check(chat).waitFor({ state: 'hidden' })
  await check(news).check()
  await server.selectOption(town.name)
  await check(relay).check()
  await done.click()
  await shows(...visible)
  await article(announcement).getByText('Announcement', { exact: true }).waitFor()
  await article(mirror).getByText('Followed from', { exact: true }).waitFor()

  const updates = feed.getByRole('combobox', { name: 'Show updates', exact: true })
  await updates.selectOption('announcements')
  await shows(announcement, mirror)
  await updates.selectOption('messages')
  await shows(message)
  await updates.selectOption('mirrors')
  await shows(mirror)
  await updates.selectOption('all')
  await shows(...visible)
  const filter = feed.getByRole('combobox', { name: 'Filter channels', exact: true })
  await filter.selectOption(String(news.id))
  await shows(announcement)
  await filter.selectOption(String(relay.id))
  await shows(mirror)
  await filter.selectOption('')
  await shows(...visible)

  // Reload before visiting Following so the preview must restore the reader's saved choices.
  await page.reload({ waitUntil: 'domcontentloaded' })
  await openFeed(page, mobile)
  await timeline.selectOption('following')
  const highlights = feed.getByRole('region', { name: 'Following', exact: true })
  await highlights.getByRole('heading', { name: 'From your channels' }).waitFor()
  await shows(announcement, mirror)
  await highlights.getByRole('button', { name: 'All channels', exact: true }).click()
  await shows(...visible)
  assert.equal(await timeline.inputValue(), 'channels')
  console.log('Following restored the two newest highlights and opened the full selection')

  const fresh = await site.api<Message>('/channels/' + chat.id + '/messages', 'POST', data.author, {
    content: 'The seed trays have arrived',
  })
  const newer = feed.getByRole('button', { name: 'Show new updates' })
  await newer.waitFor()
  await shows(...visible)
  await newer.click()
  await shows(fresh, ...visible)
  const path = '/messages/' + fresh.id
  const edited = await site.api<Message>(path, 'PATCH', data.author, {
    content: 'The seed trays are in the greenhouse',
  })
  await shows(edited, ...visible)
  assert.equal(await article(fresh).getByText(fresh.content, { exact: true }).count(), 0)
  await site.api(path, 'DELETE', data.author)
  await shows(...visible)
  console.log('New updates, live edit and live deletion passed')

  assert.deepEqual(new Set(history), new Set([chat.id, news.id, relay.id]))
  assert.deepEqual(await data.unread(), data.before, 'Preview changed an unread marker')
  assert.deepEqual(marks, [], 'A feed preview must not mark channels read')
  page.off('request', observe)

  // A saved choice cannot keep a preview visible after a permission change.
  await site.api('/channels/' + chat.id, 'PATCH', data.author, { restrict_view: true })
  await site.api('/channels/' + chat.id + '/messages', 'GET', data.reader, undefined, 404)
  await shows(announcement, mirror)
  console.log('Revoking access removed the ordinary message without a reload')

  await article(mirror).getByRole('button', { name: 'Open message' }).click()
  await feed.waitFor({ state: 'hidden' })
  await page
    .locator('[data-row][data-mid="' + mirror.id + '"]:visible')
    .first()
    .waitFor()
  console.log('Filters, read state and Open message passed for the local mirror', mirror.id)
}

async function logout(page: Page, mobile: boolean, guest = false) {
  if (mobile) {
    await page.getByRole('tab', { name: 'You', exact: true }).click()
    await page.getByRole('button', { name: 'Settings', exact: true }).last().click()
    await page.locator('[data-settings-section="profile"]:visible').click()
    await page.locator('[data-settings-logout]:visible').click()
  } else {
    const menu = await openAccountMenu(page)
    const name = guest ? 'Exit guest mode' : 'Log out'
    await menu.getByRole('button', { name, exact: true }).click()
  }
  await page.waitForURL(url => url.pathname.startsWith('/login'))
}

async function checkIsolation(page: Page, site: Site, mobile: boolean) {
  await logout(page, mobile)
  const history: number[] = []
  page.on('request', request => {
    const id = historyChannel(request)
    if (id) history.push(id)
  })
  await page.getByRole('button', { name: 'Continue as a guest' }).click()
  const guest = await openFeed(page, mobile)
  await guest.getByRole('navigation', { name: 'Public feeds' }).waitFor()
  assert.equal(await guest.locator('option[value="channels"], [data-feed-message]').count(), 0)
  assert.equal(await guest.getByRole('button', { name: 'Choose channels' }).count(), 0)
  assert.deepEqual(history, [], 'Guest feed must not fetch signed-out selections')
  if (setupOnly) return

  // The author belongs to both servers too. Access alone must not transfer the reader's choices.
  await guest.getByRole('button', { name: 'Back to Home' }).click()
  await logout(page, mobile, true)
  await page.getByRole('textbox', { name: 'Username' }).fill('gardenwriter')
  await page.getByLabel('Password', { exact: true }).fill(site.password)
  await page.locator('form button[type=submit]').last().click()
  const writer = await openFeed(page, mobile)
  await writer.getByRole('navigation', { name: 'Feed actions' }).waitFor()
  await writer.getByRole('combobox', { name: 'Timeline', exact: true }).selectOption('channels')
  await writer.getByRole('heading', { name: 'Keep up with your servers' }).waitFor()
  assert.equal(await writer.locator('[data-feed-message]').count(), 0)
  assert.deepEqual(history, [], 'An unrelated account must not fetch signed-out selections')
  console.log('Logout, guest and second account isolation passed')
}

async function check(browser: Browser, site: Site, mobile: boolean) {
  const data = await seed(site)
  const theme = mobile ? 'light' : 'dark'
  const page = await browser.newPage({
    viewport: mobile ? { width: 390, height: 844 } : { width: 1280, height: 800 },
    isMobile: mobile,
    hasTouch: mobile,
    reducedMotion: 'reduce',
    colorScheme: theme,
    serviceWorkers: 'block',
    storageState: {
      cookies: [],
      origins: [
        {
          origin: site.base,
          localStorage: [
            { name: 'rchat_token', value: data.reader },
            { name: 'rchat_theme', value: theme },
          ],
        },
      ],
    },
  })
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  page.setDefaultTimeout(15_000)
  await page.route('**/*', route =>
    new URL(route.request().url()).origin === site.base ? route.continue() : route.abort()
  )
  try {
    await page.goto(site.base, { waitUntil: 'domcontentloaded' })
    const feed = await openFeed(page, mobile)
    await feed.getByRole('navigation', { name: 'Feed actions' }).waitFor()
    assert.deepEqual(await data.unread(), data.before)
    if (setupOnly) {
      await feed.getByRole('button', { name: 'Back to Home' }).click()
    } else {
      await checkChannels(page, feed, data, site, mobile)
      await page.goto(site.base, { waitUntil: 'domcontentloaded' })
    }
    await checkIsolation(page, site, mobile)
    assert.deepEqual(errors, [])
    console.log(mobile ? 'Phone' : 'Desktop', theme, setupOnly ? 'setup passed' : 'feed passed')
  } finally {
    await page.close()
  }
}

const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM_PATH,
  args: ['--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1'],
})
try {
  for (const mobile of [false, true]) {
    await withSite(site => check(browser, site, mobile), {
      env: {
        FEATURE_P2P: 'off',
        PEERJS_BUILTIN: 'false',
        FEATURE_FOLLOWING: 'on',
        FEATURE_SOCIAL_FEED: 'on',
        FEATURE_GUEST_POSTS: 'on',
        RATE_LIMIT_PER_SECOND: '200',
        RATE_LIMIT_BURST: '900',
      },
    })
  }
} finally {
  await browser.close()
}

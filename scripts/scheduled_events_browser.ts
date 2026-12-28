// RCHAT_WEB_PORT=<hosted Next port> bun scripts/scheduled_events_browser.ts
// RCHAT_SERVER and CHROMIUM_PATH can point at local binaries. --setup-only verifies
// the two sessions, private-room boundary and a legacy stage before a frontend update.
// Set SHOTS to a directory to keep snapshots of the organizer and attendee views.
import assert from 'node:assert/strict'
import { join } from 'node:path'
import { chromium, type Browser, type Locator, type Page } from 'playwright-core'
import type {
  Channel,
  RoomEvent,
  RoomEventPage,
  RoomEventPeople,
} from '../apps/web/app/lib/api/gen'
import { apiTail } from '../apps/web/app/lib/api_version'
import { responseBody } from './browser_api'
import { withSite, type Site } from './identity/instance'

const button = (scope: Page | Locator, name: string) =>
  scope.getByRole('button', { name, exact: true })
const dialog = (page: Page, name = 'Events') => page.getByRole('dialog', { name, exact: true })
const article = (page: Page, title: string) =>
  dialog(page).getByRole('article', { name: title, exact: true })
const path = (id: number) => '/s/garden/' + id + '/'
const composer = (page: Page) => page.locator('textarea[data-composer="hosted"]:visible').first()

async function shot(page: Page, name: string) {
  if (!process.env.SHOTS) return
  await page.evaluate(() => document.fonts.ready)
  await page.screenshot({
    path: join(process.env.SHOTS, 'events-' + name + '.png'),
    animations: 'disabled',
  })
}

async function seed({ api, register }: Site) {
  const organizer = await register('organizer')
  const reader = await register('attendee')
  await api('/servers', 'POST', organizer, { name: 'garden' })
  await api('/servers/garden/join', 'POST', reader, {})
  const channel = (name: string, kind: 'text' | 'voice', restrict_view = false) =>
    api<Channel>('/servers/garden/channels', 'POST', organizer, { name, kind, restrict_view })
  const text = await channel('club', 'text')
  const voice = await channel('lounge', 'voice')
  const staff = await channel('backstage', 'voice', true)
  const start = Math.ceil(Date.now() / 60000) * 60 + 3600
  const stage = (c: Channel, title: string) =>
    api<RoomEvent>('/channels/' + c.id + '/events', 'POST', organizer, {
      title,
      description: 'Questions welcome',
      starts_at: start + 7200,
    })
  const panel = await stage(voice, 'Open microphone')
  const privateEvent = await stage(staff, 'Private planning')
  const list = async () =>
    (await api<RoomEventPage>('/servers/garden/events', 'GET', reader)).events
  assert.deepEqual(
    (await list()).map(e => e.id),
    [panel.id]
  )
  await api('/channels/' + staff.id + '/events', 'GET', reader, undefined, 404)
  return { organizer, reader, text, voice, start, panel, privateEvent, list }
}

async function client(
  browser: Browser,
  site: Site,
  token: string,
  mobile: boolean,
  errors: string[]
) {
  const page = await browser.newPage({
    viewport: mobile ? { width: 390, height: 844 } : { width: 1280, height: 800 },
    isMobile: mobile,
    hasTouch: mobile,
    timezoneId: 'UTC',
    reducedMotion: 'reduce',
    serviceWorkers: 'block',
    storageState: {
      cookies: [],
      origins: [
        {
          origin: site.base,
          localStorage: [
            { name: 'rchat_token', value: token },
            { name: 'rchat_theme', value: 'black' },
          ],
        },
      ],
    },
  })
  page.setDefaultTimeout(20_000)
  page.on('pageerror', error => errors.push(error.message))
  await page.route('**/*', route =>
    new URL(route.request().url()).origin === site.base ? route.continue() : route.abort()
  )
  // Record capture attempts across navigations; never use the operator's devices.
  await page.addInitScript(() => {
    if (!navigator.mediaDevices) return
    const get = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices)
    navigator.mediaDevices.getUserMedia = constraints => {
      if (constraints?.audio) sessionStorage.setItem('mic-requested', 'yes')
      return get(constraints)
    }
  })
  return page
}

async function silent(page: Page) {
  assert.equal(await page.evaluate(() => sessionStorage.getItem('mic-requested')), null)
  assert.equal(await button(page, 'Leave voice').count(), 0)
}

async function submit(page: Page, action: Locator, method: string, endpoint: string) {
  const [saved] = await Promise.all([
    page.waitForResponse(
      r => r.request().method() === method && apiTail(new URL(r.url()).pathname) === endpoint
    ),
    action.click(),
  ])
  assert.equal(saved.status(), 200, method + ' ' + endpoint)
  return responseBody<RoomEvent>(saved)
}

const iso = (at: number) => new Date(at * 1000).toISOString()

async function schedule(
  page: Page,
  kind: 'voice' | 'channel' | 'external',
  room: Channel,
  title: string,
  starts: number
) {
  await button(dialog(page), 'Schedule event').click()
  const form = dialog(page, 'Schedule event')
  const field = (name: string) => form.getByLabel(name, { exact: true })
  await field('Event title').fill(title)
  const select = (name: string) => form.getByRole('combobox', { name, exact: true })
  await select('Event type').selectOption(kind)
  await select(kind === 'voice' ? 'Voice channel' : 'Channel').selectOption(String(room.id))
  if (kind === 'external') await field('Location').fill('https://garden.invalid/patio')
  await field('Starts').fill(iso(starts).slice(0, 16))
  await field('Ends').fill(iso(starts + 1800).slice(0, 16))
  if (kind === 'channel') {
    await select('Repeat').selectOption('weekly')
    await select('Total events').selectOption('2')
    await shot(page, 'desktop-schedule')
  }
  const save = button(form, kind === 'channel' ? 'Schedule 2 events' : 'Schedule event')
  const saved = await submit(page, save, 'POST', '/channels/' + room.id + '/events')
  assert.deepEqual(
    [saved.kind, saved.channel_id, saved.starts_at, saved.ends_at],
    [kind, room.id, starts, starts + 1800]
  )
  await article(page, title).first().waitFor()
  return saved
}

async function events(
  site: Site,
  data: Awaited<ReturnType<typeof seed>>,
  host: Page,
  attendee: Page
) {
  const { text, voice, start, privateEvent, list } = data
  const calendar = await site.api<RoomEventPage>('/servers/garden/events', 'GET', data.organizer)
  assert(
    'timed' in calendar && calendar.timed === true,
    'The test server must advertise timed events'
  )
  console.log('The organizer API advertises timed events.')
  const visit = async (page: Page, event: RoomEvent) => {
    // Exercise a cold load, even when this channel was already selected.
    await page.goto('about:blank')
    await page.goto(site.base + path(event.channel_id) + '#event=' + event.id, {
      waitUntil: 'domcontentloaded',
    })
    return dialog(page)
  }
  const linked = async (page: Page, event: RoomEvent) => {
    await visit(page, event)
    const row = article(page, event.title)
    await row.and(page.locator(':focus')).waitFor()
    assert(await row.evaluate(el => el.scrollWidth <= el.clientWidth + 1), event.title)
    return row
  }
  await host.locator('[data-server-events]:visible').first().click()
  const reading = await schedule(host, 'channel', text, 'Book circle', start)
  const chat = await schedule(host, 'voice', voice, 'Garden chat', start + 600)
  const outing = await schedule(host, 'external', text, 'Picnic', start + 1200)
  const first = article(host, reading.title).filter({
    has: host.locator('time[datetime="' + iso(start) + '"]'),
  })
  await button(first, 'Manage event').click()
  await button(first, 'Edit event').click()
  const editor = dialog(host, 'Edit event')
  await editor.getByLabel('Event title', { exact: true }).fill('Book swap')
  const revised = await submit(
    host,
    button(editor, 'Save changes'),
    'PATCH',
    '/events/' + reading.id
  )
  assert.equal(revised.title, 'Book swap')
  await article(host, revised.title).waitFor()
  await shot(host, 'desktop-dialog')
  const series = (await list()).filter(e => e.kind === 'channel')
  assert.deepEqual(
    series.map(e => [e.title, e.starts_at]),
    [
      [revised.title, start],
      [reading.title, start + 7 * 86400],
    ]
  )
  console.log('Scheduled three event types and edited just one occurrence of a weekly pair')

  // The organizer can see this event. Even a valid channel link must not reveal it to a member.
  const denied = await visit(attendee, { ...privateEvent, channel_id: text.id })
  await denied.getByText('This event is no longer available.', { exact: true }).waitFor()
  assert.equal(await denied.getByText(privateEvent.title).count(), 0)
  const picnic = await linked(attendee, outing)
  await picnic.getByText('https://garden.invalid/patio', { exact: true }).waitFor()
  await shot(attendee, 'mobile-dialog')
  assert.equal(await picnic.locator('a').count(), 0)
  assert.equal(await button(picnic, 'Join room').count(), 0)
  await button(picnic, 'Open channel').click()
  await composer(attendee).waitFor()
  await dialog(attendee).waitFor({ state: 'hidden' })

  const invite = await linked(attendee, revised)
  assert.equal(await button(invite, 'Manage event').count(), 0)
  await button(invite, 'Notify me').click()
  await button(invite, 'Stop notifying').waitFor()
  const roster = async () =>
    (
      await site.api<RoomEventPeople>(
        '/events/' + revised.id + '/interested',
        'GET',
        data.organizer
      )
    ).users.map(u => u.username)
  assert.deepEqual(await roster(), ['attendee'])
  const owned = await linked(host, revised)
  await button(owned, 'Manage event').click()
  await button(owned, 'Who’s interested').click()
  await owned
    .getByText(/attendee/i)
    .first()
    .waitFor()
  await button(invite, 'Stop notifying').click()
  await button(invite, 'Notify me').waitFor()
  assert.deepEqual(await roster(), [])
  console.log('Anchors, private-event refusal, plain-text location and reminder opt-in/out passed')

  await attendee.goto(site.base, { waitUntil: 'domcontentloaded' })
  await attendee.getByRole('tab', { name: 'Feed', exact: true }).click()
  const feed = attendee.getByRole('region', { name: 'News feed' })
  await feed.getByRole('combobox', { name: 'Timeline', exact: true }).selectOption('events')
  for (const event of [revised, chat, outing, data.panel])
    await feed.getByText(event.title, { exact: true }).waitFor()
  assert.equal(await feed.getByText(privateEvent.title).count(), 0)
  await shot(attendee, 'mobile-feed')
  await feed.getByRole('combobox', { name: 'Filter events' }).selectOption('voice')
  const voiceCard = feed.getByRole('article')
  await voiceCard.getByText(chat.title, { exact: true }).waitFor()
  assert.equal(await voiceCard.count(), 1)
  await button(voiceCard, 'Event details').click()
  const meeting = article(attendee, chat.title)
  await meeting.waitFor()
  assert.equal(await button(meeting, 'Join room').count(), 0)

  const room = await linked(host, chat)
  const endpoint = '/events/' + chat.id
  const live = await submit(host, button(room, 'Start now'), 'PATCH', endpoint)
  assert.equal(live.status, 'live')
  await button(meeting, 'Join room').waitFor()
  await button(meeting, 'Open room').click()
  await button(attendee, 'Join voice').first().waitFor()
  await silent(attendee)
  await linked(attendee, live)
  await shot(attendee, 'mobile-live')
  await silent(host)
  await silent(attendee)
  await button(meeting, 'Join room').click()
  const leave = attendee.getByRole('button', { name: /^(Leave voice|Disconnect)$/ }).first()
  await leave.waitFor()
  await leave.click()
  await leave.waitFor({ state: 'hidden' })
  const ended = await submit(host, button(room, 'End event'), 'PATCH', endpoint)
  assert.equal(ended.status, 'ended')
  assert(!(await list()).some(e => e.id === chat.id))
  await silent(host)
  console.log(
    'Feed, manual start/end and explicit voice join passed. No automatic microphone access.'
  )
}

async function scenario(browser: Browser, site: Site) {
  const data = await seed(site)
  const errors: string[] = []
  const host = await client(browser, site, data.organizer, false, errors)
  const attendee = await client(browser, site, data.reader, true, errors)
  try {
    for (const page of [host, attendee]) {
      await page.goto(site.base + path(data.text.id), { waitUntil: 'domcontentloaded' })
      await composer(page).waitFor()
      assert.equal(await page.locator('html').getAttribute('data-theme'), 'black')
      await silent(page)
    }
    console.log('Black desktop and phone joined the text channel. The private stage stayed hidden.')
    if (!process.argv.includes('--setup-only')) await events(site, data, host, attendee)
    assert.deepEqual(errors, [])
  } finally {
    await Promise.all([host.close(), attendee.close()])
  }
}

const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM_PATH,
  args: [
    '--use-fake-device-for-media-stream',
    '--use-fake-ui-for-media-stream',
    '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
  ],
})
try {
  await withSite(site => scenario(browser, site), {
    env: {
      FEATURE_ROOM_EVENTS: 'on',
      FEATURE_P2P: 'off',
      PUBLIC_STUN: 'false',
      RELAY_ENABLED: 'false',
      ICE_SERVERS: '[]',
      RATE_LIMIT_PER_SECOND: '200',
      RATE_LIMIT_BURST: '900',
    },
  })
} finally {
  await browser.close()
}

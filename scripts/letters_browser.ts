// Run with bun scripts/letters_browser.ts and Playwright Chromium installed, or BROWSER=webkit.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import { chromium, devices, webkit, type Locator } from 'playwright-core'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { apiTail } from '../apps/web/app/lib/api_version'
import { describeIssue, layoutIssues } from '../apps/web/app/lib/layout_check'
import { measure } from './layout_audit_measure'
import type {
  DraftView,
  LetterRule,
  LetterSummary,
  LetterThread,
} from '../apps/web/app/lib/api/gen'
import type { LetterDraft } from '../apps/web/app/lib/letters/types'

const base = new URL('../apps/web/', import.meta.url)
const bundle = await Bun.build({
  entrypoints: [fileURLToPath(new URL('app/lib/__tests__/browser/account_inbox.tsx', base))],
  target: 'browser',
  external: ['/fonts/*'],
  define: { 'process.env.NODE_ENV': '"production"', 'process.env': '{}' },
})
if (!bundle.success) throw new AggregateError(bundle.logs, 'Cannot build inbox fixture')
const js = await bundle.outputs[0].text()
const from = fileURLToPath(new URL('app/globals.css', base))
const { css } = await postcss([tailwind({ base: fileURLToPath(base) })]).process(
  await Bun.file(from).text(),
  { from }
)

const letter = (folder: string): LetterSummary => ({
  cid: folder,
  author: 'alex',
  subject: folder === 'archive' ? 'Trip itinerary' : 'Meeting minutes',
  snippet: 'Where should we meet?',
  last_at: 1797200000,
  snooze_until: null,
  follow_up_at: null,
  unread: true,
  count: 1,
  folder,
})
const archive = letter('archive')
const thread: LetterThread = {
  cid: archive.cid,
  subject: archive.subject,
  folder: archive.folder,
  pinned: false,
  muted: false,
  snooze_until: null,
  follow_up_at: null,
  unread: 1,
  messages: [
    {
      cid: archive.cid,
      id: 'first',
      parent: null,
      sealed: null,
      subject: archive.subject,
      author: 'alex',
      from: 'alex',
      to: ['reader', 'bob'],
      cc: ['carol'],
      reasons: 'to',
      body: 'Outside the museum at noon?',
      ts: archive.last_at,
      read: false,
      hidden: false,
      request: false,
    },
  ],
}

const browser =
  process.env.BROWSER === 'webkit'
    ? await webkit.launch({ executablePath: process.env.WEBKIT_PATH })
    : await chromium.launch({ executablePath: process.env.CHROMIUM_PATH })
try {
  for (const [name, device, scale, expanded] of [
    ['desktop', { viewport: { width: 1280, height: 800 }, hasTouch: false }, 1, false],
    [
      'phone',
      { viewport: { width: 360, height: 640 }, hasTouch: true, deviceScaleFactor: 2 },
      1,
      false,
    ],
    ['small', devices['iPhone SE'], 2, false],
    ['iphone', devices['iPhone SE'], 1, true],
    ['pixel', devices['Pixel 8'], 1, true],
    ['mailbox', { viewport: { width: 1280, height: 800 }, hasTouch: false }, 1, true],
  ] as const) {
    const hasTouch = device.hasTouch
    const sources = name === 'iphone'
    const theme = sources ? 'black' : hasTouch ? 'light' : 'dark'
    const page = await browser.newPage(device)
    page.setDefaultTimeout(5000)
    const errors: Error[] = []
    page.on('pageerror', error => errors.push(error))
    const inbox = Promise.withResolvers<void>()
    const firstOpen = Promise.withResolvers<void>()
    const sent: [string, LetterDraft][] = []
    const drafts = new Map<string, DraftView>()
    const attempts: string[] = []
    const canceled: string[] = []
    let rules: LetterRule[] = []
    const timers: Record<string, number | null>[] = []
    const conversation = structuredClone(thread)
    let marked = 0
    const copies = [1, 2, 3, 4].map(i => ({
      ...letter('inbox'),
      cid: 'copy-' + i,
      subject: (i === 2 ? 'Family' : 'Travel') + ' ' + i,
    }))
    const updates: string[] = []
    let opens = 0
    let inboxReads = 0
    let refused = false
    await page.route('**/*', async route => {
      const req = route.request()
      const url = new URL(req.url())
      if (url.origin === 'https://shown.test' && url.pathname === '/')
        return route.fulfill({
          contentType: 'text/html',
          body: `<!doctype html><html data-theme="${theme}"><meta name="viewport" content="width=device-width"><style>${css}html{--app-zoom:${scale}}main{height:100dvh;display:flex;flex-direction:column;${expanded ? '' : 'max-width:26rem'}}</style><body><script type="module" src="/bundle.js"></script></body></html>`,
        })
      if (url.origin === 'https://shown.test' && url.pathname === '/bundle.js')
        return route.fulfill({ contentType: 'application/javascript', body: js })
      if (url.origin !== 'https://owner.test') return route.abort()
      const path = apiTail(url.pathname)
      if (path === '/inbox')
        return route.fulfill({
          json: { items: [], next: null, until: { friends: 0, groups: 0, pings: 0 } },
        })
      if (path === '/letters/counts') return route.fulfill({ json: { inbox: 1, requests: 2 } })
      if (path === '/letters' && req.method() === 'GET') {
        const folder = url.searchParams.get('folder') ?? 'inbox'
        if (folder === 'inbox') {
          inboxReads++
          await inbox.promise
        }
        const items = copies.filter(item => item.folder === folder)
        if (folder !== 'inbox' && folder !== 'trash') items.unshift(letter(folder))
        return route.fulfill({ json: items })
      }
      const copy = path?.match(/^\/letters\/(copy-\d+)(?:\/(archive|restore|trash|read))?$/)
      if (copy) {
        const [, cid, action] = copy
        const item = copies.find(row => row.cid === cid)!
        if (!action) {
          opens++
          return route.fulfill({
            json: {
              ...thread,
              cid,
              folder: item.folder,
              unread: 0,
              messages: thread.messages.map(m => ({ ...m, cid, read: true })),
            },
          })
        }
        assert.equal(req.method(), 'POST')
        updates.push(cid + '/' + action)
        if (action === 'trash' && cid === 'copy-2' && !refused) {
          refused = true
          copies.push({ ...letter('inbox'), cid: 'copy-5', subject: 'New arrival' })
          return route.fulfill({ status: 400, json: { error: 'Could not move this letter.' } })
        }
        if (action === 'read') item.unread = false
        else item.folder = action === 'restore' ? 'inbox' : action
        return route.fulfill({ json: { ok: true } })
      }
      if (path === '/letters/rules') {
        if (req.method() === 'PUT') rules = req.postDataJSON().rules
        return route.fulfill({ json: { rules } })
      }
      if (path === '/letters/drafts') return route.fulfill({ json: [...drafts.values()] })
      if (path?.startsWith('/letters/drafts/')) {
        const id = path.split('/').at(-1)!
        const prior = drafts.get(id)
        if (req.method() === 'DELETE') {
          if (prior && Number(url.searchParams.get('updated_at')) === prior.updated_at) {
            drafts.delete(id)
            canceled.push(id)
            return route.fulfill({ json: { ok: true } })
          }
          return route.fulfill({ status: 404, json: { error: 'Draft changed' } })
        }
        const body = req.postDataJSON()
        attempts.push(id)
        if (attempts.length === 1)
          return route.fulfill({ status: 400, json: { error: 'Pick another time' } })
        if (body.id !== id || body.updated_at !== prior?.updated_at)
          return route.fulfill({ status: 409, json: { error: 'Draft changed' } })
        const saved: DraftView = {
          ...body,
          parent: body.parent ?? null,
          updated_at: (prior?.updated_at ?? 0) + 1,
        }
        drafts.set(id, saved)
        return route.fulfill({ json: saved })
      }
      if (path === '/letters/archive') {
        if (req.method() === 'PATCH') {
          const timer = req.postDataJSON()
          timers.push(timer)
          Object.assign(conversation, { snooze_until: null, follow_up_at: null }, timer)
          return route.fulfill({ json: { ok: true } })
        }
        await firstOpen.promise
        return route.fulfill({ json: { ...conversation, unread: marked ? 0 : 1 } })
      }
      if (path === '/letters/archive/read') {
        marked++
        return route.fulfill({ json: { ok: true } })
      }
      if (
        (path === '/letters' || path === '/letters/archive/messages') &&
        req.method() === 'POST'
      ) {
        const draft: LetterDraft = req.postDataJSON()
        sent.push([path, draft])
        const id = 'sent' + sent.length
        if (path.endsWith('/messages') && draft.parent)
          conversation.messages.push({
            ...thread.messages[0],
            id,
            parent: draft.parent,
            author: 'reader',
            from: 'reader',
            reasons: 'author',
            read: true,
            to: draft.to,
            cc: draft.cc,
            body: draft.body,
            ts: archive.last_at + sent.length,
          })
        return route.fulfill({ json: { cid: archive.cid, id, local: [], remote: [] } })
      }
      return route.abort()
    })
    const pending = page.waitForRequest(req => req.url().includes('folder=inbox'))
    await page.goto(
      'https://shown.test/' + (sources ? '?sources#letters' : expanded ? '#letters' : '')
    )
    const button = (name: string) => page.getByRole('button', { name, exact: true })
    const field = (name: string) => page.getByRole('textbox', { name, exact: true })
    const recipient = (name: string) => page.getByRole('combobox', { name, exact: true })
    const box = async (locator: Locator) => {
      const rect = await locator.boundingBox()
      assert.ok(rect, `${name} missing ${locator}`)
      return rect
    }
    const aligned = (a: number, b: number, label: string) =>
      assert.ok(Math.abs(a - b) <= 1, `${name} ${label} (${a} vs ${b})`)
    const chooseFolder = async (name: string) => {
      const rail = page.getByRole('navigation', { name: 'Letter folders' })
      if (await rail.isVisible()) {
        await rail.getByText(name, { exact: true }).click()
        return
      }
      await page.getByRole('button', { name: /choose folder/i }).click()
      const picker = page.getByRole('dialog', { name: 'Letter folders' })
      await picker.getByText(name, { exact: true }).click()
      await picker.waitFor({ state: 'hidden' })
    }
    const noOverflow = async () => {
      assert.ok(await page.locator('main').evaluate(el => el.scrollWidth <= el.clientWidth))
      const { layout, frame } = await measure(page)
      const issues = layoutIssues(layout, frame).map(describeIssue)
      assert.deepEqual(issues, [], name)
    }
    const screenshot = async (scene: string) => {
      const dir = process.env.LETTERS_SHOTS
      if (dir)
        await page.locator('main').screenshot({
          path: `${dir}/${name}-${scene}.png`,
          scale: 'css',
        })
    }
    // Finish the inbox request last. It must not displace the selected archive.
    if (!expanded) await page.getByRole('tab', { name: 'Letters' }).click()
    await pending
    if (sources) {
      const picker = page.getByRole('group', { name: 'Letter mailbox' })
      await picker.getByRole('button', { name: /1 unread letter/ }).waitFor()
      await picker.getByRole('button', { name: /P2P.*Travel/ }).waitFor()
      // Keep the source picker, folder and search on a single surface when
      // folding or unfolding. At high zoom the source strip scrolls separately.
      for (const [width, height, zoom] of [
        [320, 568, 1],
        [390, 700, 1],
        [820, 1080, 1],
        [320, 568, 2],
      ]) {
        await page.setViewportSize({ width, height })
        await page.evaluate(
          z => document.documentElement.style.setProperty('--app-zoom', String(z)),
          zoom
        )
        const strip = await box(picker)
        const folder = await box(page.locator('[data-letter-folders]'))
        const compose = await box(button('New letter'))
        const search = await box(page.locator('[data-letter-search]'))
        aligned(strip.x + 8 * zoom, folder.x, 'source and folder inset')
        aligned(folder.x, search.x, 'folder and search inset')
        aligned(
          folder.y + folder.height / 2,
          compose.y + compose.height / 2,
          'folder and compose row'
        )
        assert.ok(folder.y - strip.y - strip.height <= 4 * zoom + 1)
        assert.ok(search.y - folder.y - folder.height <= 10 * zoom + 1)
        if (zoom === 1) assert.ok(await picker.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
        for (const target of [picker, page.locator('[data-letter-pane="list"]')]) {
          const fill = await target.evaluate(el => {
            for (let node: Element | null = el; node; node = node.parentElement) {
              const color = getComputedStyle(node).backgroundColor
              if (color !== 'rgba(0, 0, 0, 0)') return color
            }
          })
          assert.equal(fill, 'rgb(0, 0, 0)', `Black mailbox at ${width}px, zoom ${zoom}`)
        }
        await noOverflow()
        await screenshot(`sources-${width}-${zoom}`)
      }
      await page.setViewportSize(device.viewport)
      await page.evaluate(() => document.documentElement.style.removeProperty('--app-zoom'))
    }
    await chooseFolder('Archive')
    const letters = page.getByRole('list', { name: 'Letters' })
    const row = letters.getByText(archive.subject, { exact: true })
    await row.waitFor()
    inbox.resolve()
    await page.waitForLoadState('networkidle')
    await row.waitFor()
    assert.equal(await page.getByText(letter('inbox').subject).count(), 0)
    await noOverflow()
    const search = await box(page.locator('[data-letter-search]'))
    const refresh = await box(button('Refresh letters'))
    const pin = await box(button('Pin letter'))
    const item = letters.getByRole('listitem').first()
    const checkbox = item.getByRole('checkbox')
    aligned(search.x, (await box(item)).x, 'search and list gutter')
    aligned(search.x, (await box(checkbox)).x, 'search and checkbox gutter')
    aligned(refresh.x + refresh.width / 2, pin.x + pin.width / 2, 'refresh and pin column')
    const subject = await box(row)
    aligned(subject.x, (await box(letters.getByText('alex', { exact: true }))).x, 'sender column')
    aligned(subject.x, (await box(letters.getByText(archive.snippet))).x, 'preview column')
    await screenshot('list')
    if (hasTouch) {
      await checkbox.tap()
      assert(await checkbox.isChecked())
      const bar = page.getByRole('group', { name: 'Selected letters' })
      const metrics = await bar.evaluate(el => ({
        overflow: el.scrollWidth - el.clientWidth,
        controls: [...el.querySelectorAll('button')].map(button => [
          button.offsetWidth,
          button.offsetHeight,
        ]),
      }))
      assert(metrics.overflow <= 1 && metrics.controls.length >= 3, JSON.stringify(metrics))
      for (const [w, h] of metrics.controls) assert(w >= 44 && h >= 44, JSON.stringify(metrics))
      await noOverflow()
      await button('Clear selection').tap()
      assert(!(await checkbox.isChecked()))
    }

    // Back should abandon the selected letter without marking it read.
    const opening = page.waitForRequest(req => req.url().endsWith('/letters/archive'))
    await row.click()
    await opening
    await button('Back to Archive').click()
    firstOpen.resolve()
    await page.waitForLoadState('networkidle')
    await row.waitFor()
    assert.equal(marked, 0)

    await row.click()
    await page.getByText('Outside the museum at noon?').waitFor()
    await noOverflow()
    if (name === 'mailbox') {
      const list = await box(page.locator('[data-letter-pane="list"] header'))
      const reader = await box(
        page.locator('[data-letter-pane="reader"] [data-letter-scroll] > header')
      )
      aligned(list.y + list.height, reader.y + reader.height, 'list and reader dividers')
    }
    await screenshot('reader')
    await button('More letter actions').click()
    await button('Pin').waitFor()
    await button('Move to trash').waitFor()
    await page.keyboard.press('Escape')
    for (const action of ['Forward a copy', 'Forward as text']) {
      await button('Forward').click()
      await button(action).click()
      await page.getByRole('dialog', { name: 'Forward message' }).waitFor({ state: 'hidden' })
      assert.equal(await recipient('To').inputValue(), '')
      assert.equal(
        (await field('Message').inputValue()).includes('Outside the museum'),
        action === 'Forward as text'
      )
      await button('Close composer').click()
    }
    await button('Reply').click()
    await field('Message').fill('See you there!')
    await button('Send').click()
    await field('Message').waitFor({ state: 'detached' })
    const [path, draft] = sent[0]
    assert.equal(path, '/letters/archive/messages')
    assert.equal(draft.parent, 'first')
    assert.deepEqual(draft.to, ['alex'])
    assert.deepEqual(draft.cc, [])
    assert.deepEqual(draft.bcc, [])
    assert.equal(marked, 1)
    await row.click()
    await button('Reply all').first().click()
    await recipient('Cc').waitFor()
    assert.equal(await recipient('Bcc').count(), 0)
    // An unbroken reference must wrap in both the timeline and a selected branch.
    await field('Message').fill(
      'This works for everyone. Reference ' + 'abcdefgh12345678'.repeat(12)
    )
    await button('Send').click()
    await field('Message').waitFor({ state: 'detached' })
    const [replyPath, replyAll] = sent[1]
    assert.equal(replyPath, path)
    assert.equal(replyAll.parent, 'first')
    assert.deepEqual(replyAll.to, ['alex', 'bob'])
    assert.deepEqual(replyAll.cc, ['carol'])
    assert.deepEqual(replyAll.bcc, [])

    await button('New letter').click()
    await recipient('To').fill('Bob, bob@owner.test')
    await field('Subject').fill('Tomorrow')
    assert.equal(await button('Remove bob').count(), 1)
    await field('Message').fill('The museum opens at noon.')
    await noOverflow()
    await screenshot('compose')
    await button('Cc / Bcc').click()
    await recipient('Bcc').fill('dana')
    await recipient('Bcc').blur()
    await button('Remove dana').waitFor()
    const cc = await box(recipient('Cc'))
    const bcc = await box(recipient('Bcc'))
    if (name === 'mailbox') aligned(cc.y, bcc.y, 'copy fields with different recipient counts')
    else aligned(cc.x, bcc.x, 'stacked copy fields')
    await noOverflow()
    await screenshot('copies')
    await button('Hide Cc').click()
    assert.equal(await recipient('Cc').count(), 0)
    await recipient('Bcc').waitFor()
    await button('Close composer').click()
    await chooseFolder('Drafts')
    const draftSearch = await box(page.getByRole('searchbox', { name: /Search drafts/ }))
    aligned(search.height, draftSearch.height, 'mailbox and draft search heights')
    await noOverflow()
    await screenshot('drafts')
    await page.getByRole('button', { name: /Resume draft .*Tomorrow/ }).click()
    assert.equal(await field('Message').inputValue(), 'The museum opens at noon.')
    assert.equal(await recipient('Bcc').inputValue(), 'dana')
    assert.equal(await recipient('Cc').count(), 0)
    await button('Send').click()
    await field('Message').waitFor({ state: 'detached' })
    assert.equal(sent.length, 3)
    const [createPath, created] = sent[2]
    assert.equal(createPath, '/letters')
    assert.deepEqual(created.to, ['bob'])
    assert.deepEqual(created.bcc, ['dana'])
    assert.equal(created.parent, undefined)
    assert.equal(created.body, 'The museum opens at noon.')
    await button('New letter').waitFor()

    // Keep scheduled replies attached to their original parent across edits.
    await row.click()
    await button('Reply').first().click()
    await field('Message').fill('A private scheduled reply')
    await button('Send later').click()
    const schedule = page.getByRole('dialog', { name: 'Schedule letter', exact: true })
    await schedule.getByRole('button', { name: 'Schedule', exact: true }).click()
    await schedule.getByRole('alert').waitFor()
    await schedule.getByRole('button', { name: 'Schedule', exact: true }).click()
    await page.getByText('Letter scheduled.', { exact: true }).waitFor()
    const [saved] = drafts.values()
    assert.deepEqual(attempts, [saved.id, saved.id])
    assert.equal(saved.parent, 'first')
    assert.equal(saved.updated_at, 1)
    await chooseFolder('Scheduled')
    await button('Edit and reschedule').click()
    assert.equal(await field('Message').inputValue(), 'A private scheduled reply')
    assert.equal(await button('Send').count(), 0)
    await field('Message').fill('Revised')
    await button('Save and schedule').click()
    await schedule.getByRole('button', { name: 'Schedule', exact: true }).click()
    await page.getByText('Scheduled letter updated.', { exact: true }).waitFor()
    assert.equal(drafts.size, 1)
    assert.equal(drafts.get(saved.id)?.body, 'Revised')
    assert.equal(drafts.get(saved.id)?.updated_at, 2)
    await noOverflow()
    await button('Cancel send').click()
    await button('Delete permanently').click()
    await page.getByText('Scheduled letter canceled.', { exact: true }).waitFor()
    assert.deepEqual(canceled, [saved.id])
    assert.equal(drafts.size, 0)
    await button('Back to letters').click()
    await chooseFolder('Letter rules')
    await button('Add rule').click()
    await field('Match text').fill('Travel')
    await page.getByRole('combobox', { name: 'Then' }).selectOption('label')
    await field('Label name').fill('Trips')
    await noOverflow()
    await button('Save rules').click()
    await row.waitFor()
    assert.deepEqual(rules, [
      {
        field: 'subject',
        pattern: 'Travel',
        action: 'label',
        label: 'Trips',
        stop: true,
        enabled: true,
      },
    ])

    // The two replies share a parent. Navigating between branches keeps that parent visible.
    await row.click()
    const firstReply = page.getByText(draft.body, { exact: true })
    const secondReply = page.getByText(replyAll.body, { exact: true })
    await firstReply.waitFor()
    await secondReply.waitFor()
    await noOverflow()
    await page.getByRole('heading', { name: archive.subject }).press('t')
    await page.getByText('Branch 2 of 2').waitFor()
    await noOverflow()
    assert.equal(await firstReply.count(), 0)
    await secondReply.waitFor()
    await page.keyboard.press('[')
    await firstReply.waitFor()
    assert.equal(await secondReply.count(), 0)
    await page.getByText('Outside the museum at noon?').waitFor()
    await button('Timeline').click()
    await secondReply.waitFor()
    assert.equal(await page.getByRole('article').count(), 3)
    for (const [action, title, confirm, cancel, fieldName] of [
      ['Snooze', 'Snooze letter', 'Snooze', 'Unsnooze', 'snooze_until'],
      [
        'Follow up if no reply',
        'Follow up if no reply',
        'Set follow-up',
        'Cancel follow-up',
        'follow_up_at',
      ],
    ] as const) {
      if (!hasTouch && action === 'Snooze') {
        await page.getByRole('heading', { name: archive.subject }).press('s')
      } else {
        await button('More letter actions').click()
        await button(action).click()
      }
      const picker = page.getByRole('dialog', { name: title, exact: true })
      await picker.waitFor()
      await picker.getByRole('button', { name: confirm, exact: true }).click()
      await button('Back to Archive').waitFor({ state: 'hidden' })
      await row.waitFor()
      assert.ok((timers.at(-1)?.[fieldName] ?? 0) > Date.now() / 1000)
      await row.click()
      await button(cancel).click()
      await button('Back to Archive').waitFor({ state: 'hidden' })
      await row.waitFor()
      assert.deepEqual(timers.at(-1), { [fieldName]: null })
      await row.click()
    }
    await noOverflow()
    if (name === 'mailbox') {
      await button('Back to Archive').click()
      await chooseFolder('Inbox')
      const entry = (i: number) => letters.locator(`[data-letter-id="copy-${i}"]`)
      const check = (i: number) =>
        letters.locator(`[data-mail-item="copy-${i}"]`).getByRole('checkbox')
      const picked = async () =>
        letters
          .locator('[data-mail-selected]')
          .evaluateAll(items => items.map(el => el.getAttribute('data-mail-item')))
      await check(1).click()
      await entry(3).click({ modifiers: ['Shift'] })
      assert.deepEqual(await picked(), ['copy-1', 'copy-2', 'copy-3'])
      await entry(2).click({ modifiers: ['Control'] })
      await entry(4).click({ modifiers: ['Meta'] })
      assert.deepEqual(await picked(), ['copy-1', 'copy-3', 'copy-4'])
      await entry(4).press('Control+a')
      assert.equal((await picked()).length, 4)
      await entry(4).press('Escape')
      assert.deepEqual(await picked(), [])
      await entry(1).press('Space')
      assert.deepEqual(await picked(), ['copy-1'])
      const handled = await entry(1).evaluate(
        el =>
          !el.dispatchEvent(
            new KeyboardEvent('keydown', {
              key: ' ',
              code: 'Space',
              repeat: true,
              bubbles: true,
              cancelable: true,
            })
          )
      )
      assert(handled)
      assert.deepEqual(await picked(), ['copy-1'])
      await entry(1).press('Escape')
      await entry(1).press('Shift+ArrowDown')
      assert.deepEqual(await picked(), ['copy-1', 'copy-2'])
      await entry(2).press('Escape')
      const searchLetters = page.locator('[data-letter-search]')
      await searchLetters.fill('Travel')
      await searchLetters.press('Control+a')
      assert.deepEqual(await picked(), [])
      await entry(3).press('Meta+a')
      assert.deepEqual(await picked(), ['copy-1', 'copy-3', 'copy-4'])
      const before = inboxReads
      const refreshed = page.waitForResponse(r => r.url().includes('folder=inbox'))
      await button('Archive selected').click()
      await refreshed
      await entry(4).waitFor({ state: 'hidden' })
      await page.getByText('No letters match this search or filter.').waitFor()
      assert.deepEqual(updates, ['copy-1/archive', 'copy-3/archive', 'copy-4/archive'])
      assert.equal(inboxReads, before + 1)
      await searchLetters.fill('')
      await entry(2).waitFor()
      await chooseFolder('Archive')
      await check(1).click()
      await entry(3).click({ modifiers: ['Control'] })
      // Sent is a view, not a destination. A failed drop must not select
      // a neighbouring folder or leak the subject into the drag preview.
      await entry(1).dragTo(page.locator('[data-letter-folder="sent"]'))
      assert.equal(updates.length, 3)
      assert.deepEqual(await picked(), ['copy-1', 'copy-3'])
      const target = page.locator('[data-mail-drop="trash"]')
      const from = await box(entry(1))
      const to = await box(target)
      await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2)
      await page.mouse.down()
      try {
        await page.mouse.move(to.x + to.width / 2, to.y + to.height / 2, { steps: 8 })
        await page.locator('[data-mail-drop="trash"][data-mail-over]').waitFor()
        assert.equal(await page.locator('.drag-ghost[data-filing]').textContent(), 'Move 2 items')
      } finally {
        await page.mouse.up()
      }
      await entry(3).waitFor({ state: 'hidden' })
      assert.deepEqual(updates.slice(3), ['copy-1/trash', 'copy-3/trash'])
      assert.equal(opens, 0)
      await chooseFolder('Trash')
      await entry(1).click({ button: 'right' })
      await page.getByRole('menuitem', { name: 'Move to inbox' }).click()
      await entry(1).waitFor({ state: 'hidden' })
      assert.equal(updates.at(-1), 'copy-1/restore')
      assert.equal(opens, 0)
      await entry(3).click()
      const reading = page.locator('[data-letter-pane="reader"]')
      await reading.getByText('This letter is in Trash.').waitFor()
      await check(3).click()
      await button('Move selected to inbox').click()
      await reading.waitFor({ state: 'hidden' })
      assert.equal(updates.at(-1), 'copy-3/restore')
      assert.equal(opens, 1)
      await page.waitForFunction(() => document.activeElement?.hasAttribute('data-letter-search'))
      await chooseFolder('Inbox')
      await entry(2).press('Control+a')
      await button('Move selected to trash').click()
      await entry(1).waitFor({ state: 'hidden' })
      await entry(3).waitFor({ state: 'hidden' })
      assert.deepEqual(updates.slice(-3), ['copy-1/trash', 'copy-2/trash', 'copy-3/trash'])
      // A failed move leaves only the refused copy checked. Retrying must
      // not repeat successful requests or open any of the letters.
      const warning = page.locator('[data-letter-pane="list"]').getByRole('alert')
      await warning.waitFor()
      assert.match(await warning.innerText(), /1/)
      assert.deepEqual(await picked(), ['copy-2'])
      await check(5).click()
      assert.deepEqual(await picked(), ['copy-2', 'copy-5'])
      assert.match(await warning.innerText(), /1 letter could not be updated/)
      await check(2).click()
      assert.deepEqual(await picked(), ['copy-5'])
      assert.equal(await warning.count(), 0)
      await button('Clear selection').click()
      await check(5).click()
      assert.deepEqual(await picked(), ['copy-5'])
      assert.equal(await warning.count(), 0)
      await entry(5).press('Escape')
      await check(2).click()
      assert.equal(await warning.count(), 0)
      const retryAt = updates.length
      await button('Move selected to trash').click()
      await entry(2).waitFor({ state: 'hidden' })
      assert.deepEqual(updates.slice(retryAt), ['copy-2/trash'])
      assert.equal(opens, 1)
      await chooseFolder('Requests')
      await letters.locator('[data-letter-id="requests"]').waitFor()
      assert.equal(await letters.getByRole('checkbox').count(), 0)
      assert.equal(await letters.getByRole('button', { name: 'Pin letter' }).count(), 0)
    }
    assert.deepEqual(errors, [])
    console.log(
      name,
      'Letters folders, selection, drafts, scheduled replies, rules, reminders and reply branches passed'
    )
    await page.close()
  }
} finally {
  await browser.close()
}

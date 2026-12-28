// bun scripts/message_alignment_browser.tsx. Measure the real rows with the app's stylesheet.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, firefox, webkit } from 'playwright-core'
import { renderToStaticMarkup } from 'react-dom/server'
import { MessageRow } from '../apps/web/app/components/message_row'
import { AccountProvider } from '../apps/web/app/lib/client/react'
import { DISPLAY_DEFAULT, displayVars, TEXT } from '../apps/web/app/lib/display'
import { useDisplay } from '../apps/web/app/lib/display_store'
import { HostedDm } from '../apps/web/app/lib/place/place'
import { PlaceProvider } from '../apps/web/app/lib/place/react'
import { msg, user } from '../apps/web/app/lib/__tests__/fixtures'
import { peerPlace } from '../apps/web/app/lib/__tests__/helpers/peer_place'
import { NO_HANDLERS } from '../apps/web/app/lib/__tests__/helpers/peer_row'
import { createPeerFixture } from '../apps/web/app/lib/__tests__/peer_fixture'
import { testAccount } from '../apps/web/app/lib/__tests__/test_account'

const account = testAccount('reader')
const hosted = HostedDm.open(account, 1)
const peer = peerPlace(createPeerFixture(account, 'reader'))
const author = user('helloworld', { display_name: 'Helloworld' })
// In a 12-hour locale, a single group can span both one- and two-digit hours.
const sentAt = (i: number) => new Date(2025, 11, 23, 21, 59 + i).getTime() / 1000
const messages = ['hello', 'corvex.', 'A sentence that wraps over several lines. '.repeat(5)]
const rows = (inThread: boolean) =>
  renderToStaticMarkup(
    <AccountProvider session={account}>
      {[hosted, peer].map(place => (
        <section key={place.kind} data-place={place.kind}>
          <PlaceProvider place={place}>
            {messages.map((content, i) => (
              <MessageRow
                key={i}
                m={msg(i + 1, {
                  author,
                  created_at: sentAt(i),
                  content,
                  channel_id: null,
                  dm_id: 1,
                })}
                first={i === 0}
                last={i === messages.length - 1}
                inThread={inThread}
                local={place === peer}
                divider={false}
                mentioned={false}
                flash={false}
                server={null}
                canEdit={false}
                canReply={false}
                canForward={false}
                thread={null}
                canDelete={false}
                canReact={false}
                canUnreact={false}
                editing={false}
                on={NO_HANDLERS}
              />
            ))}
          </PlaceProvider>
        </section>
      ))}
    </AccountProvider>
  )

const base = fileURLToPath(new URL('../apps/web', import.meta.url))
const from = base + '/app/globals.css'
const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })
const engine =
  process.env.BROWSER === 'webkit' ? webkit : process.env.BROWSER === 'firefox' ? firefox : chromium
const browser = await engine.launch({
  executablePath: process.env[engine.name().toUpperCase() + '_PATH'],
})
try {
  const page = await browser.newPage({ viewport: { width: 760, height: 900 } })
  await page.route('**/*', route => route.abort())
  let count = 0
  let worst = 0
  for (const mode of ['comfortable', 'thread', 'compact', 'pictures']) {
    const compact = mode === 'compact' || mode === 'pictures'
    const display = { ...DISPLAY_DEFAULT, compact, compactAvatars: mode === 'pictures' }
    useDisplay.setState({ display })
    await page.setContent(`<!doctype html><style>${css}</style><body>${rows(mode === 'thread')}`)
    if (!compact) {
      const row = page.locator('[data-grouped]').first()
      const opacity = () => row.locator('time').evaluate(el => getComputedStyle(el).opacity)
      await page.mouse.move(0, 0)
      assert.equal(await opacity(), '0')
      await row.hover()
      assert.equal(await opacity(), '1')
    }
    for (const [text, zoom, width] of [
      [TEXT.initial, 1, 320],
      [TEXT.max, 1, 390],
      [TEXT.min, 1, 760],
      [TEXT.initial, 1.6, 760],
      [TEXT.max, 2, compact ? 390 : 760],
    ]) {
      await page.setViewportSize({ width, height: 900 })
      const results = await page.evaluate(
        vars => {
          for (const [key, value] of Object.entries(vars))
            document.documentElement.style.setProperty(key, value)
          const middle = (r: DOMRect) => (r.top + r.bottom) / 2
          // A text range reports separate rectangles for the lines of a wrapping paragraph.
          const lines = (el: Element) => {
            const range = document.createRange()
            range.selectNodeContents(
              document.createTreeWalker(el, NodeFilter.SHOW_TEXT).nextNode()!
            )
            return range.getClientRects()
          }
          return [...document.querySelectorAll('[data-row]')].map(row => {
            const p = row.querySelector('.md-p')!
            const time = row.querySelector('time')!
            const name = row.querySelector('.streamer.font-medium')
            const inline = !!row.querySelector('[data-compact]')
            const header = name && !inline
            const reference = header ? name : p
            const line =
              reference.getBoundingClientRect().top +
              parseFloat(getComputedStyle(reference).lineHeight) / 2
            const stamp = time.getBoundingClientRect()
            const beside = (name ?? p).getBoundingClientRect()
            return {
              place: row.closest('section')!.dataset.place,
              id: row.getAttribute('data-mid'),
              inline,
              font: parseFloat(getComputedStyle(p).fontSize),
              lineCount: lines(p).length,
              timeOffset: Math.abs(middle(stamp) - line),
              textOffset: Math.abs(middle(lines(time)[0]) - middle(lines(reference)[0])),
              nameOffset: inline ? Math.abs(middle(name!.getBoundingClientRect()) - line) : 0,
              gap: header ? stamp.left - beside.right : beside.left - stamp.right,
              left: stamp.left,
              body: p.getBoundingClientRect().left,
              bodyWidth: p.getBoundingClientRect().width,
              iso: time.dateTime,
              tooltip: time.dataset.tooltip,
            }
          })
        },
        displayVars({ ...display, text, zoom })
      )
      assert.equal(results.length, messages.length * 2)
      for (const result of results) {
        const detail = JSON.stringify({ mode, text, zoom, ...result })
        assert.equal(result.inline, compact, detail)
        assert.equal(
          result.iso,
          new Date(sentAt(Number(result.id) - 1) * 1000).toISOString(),
          detail
        )
        assert(result.tooltip, detail)
        assert(Math.abs(result.font - text * zoom) < 0.1, detail)
        if (result.id === '3') assert(result.lineCount > 1, detail)
        assert(result.timeOffset < 0.1 && result.nameOffset <= 0.5, detail)
        assert(result.textOffset <= 1, detail)
        assert(result.gap > 0 && result.left >= 0, detail)
        assert(result.bodyWidth >= result.font, detail)
        assert(Math.abs(result.body - results[0].body) < 0.1, detail)
        count++
        worst = Math.max(worst, result.timeOffset)
      }
    }
  }
  console.log(
    `${engine.name()} passed ${count} message rows, maximum first-line center offset ${worst.toFixed(3)} CSS px`
  )
} finally {
  await browser.close()
  account.store.dispose()
}

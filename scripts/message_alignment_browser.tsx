// bun scripts/message_alignment_browser.tsx. Measure the real rows with the app's stylesheet.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, firefox, webkit } from 'playwright-core'
import { renderToStaticMarkup } from 'react-dom/server'
import { MarkdownMessage } from '../apps/web/app/components/markdown_message'
import { MessageRow } from '../apps/web/app/components/message_row'
import { SystemNotice } from '../apps/web/app/components/system_messages'
import { AccountProvider } from '../apps/web/app/lib/client/react'
import { DISPLAY_DEFAULT, displayVars, TEXT } from '../apps/web/app/lib/display'
import { useDisplay } from '../apps/web/app/lib/display_store'
import { HostedDm } from '../apps/web/app/lib/place/place'
import { PlaceProvider } from '../apps/web/app/lib/place/react'
import { media, msg, user } from '../apps/web/app/lib/__tests__/fixtures'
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
const withActivity = [
  messages[0],
  '[Read this](https://chat.example/conversation)',
  messages[2],
  'one',
  'two',
]
const reactions = [...'👍😀🙂🌈✨🚀🎂🍎⭐'].map((emoji, i) => ({
  emoji,
  count: [1, 99][i] ?? 123,
  me: !i,
  first_at: i,
}))
const rows = (inThread: boolean, { activity = false, crowded = false } = {}) =>
  renderToStaticMarkup(
    <AccountProvider session={account}>
      {[hosted, peer].map(place => (
        <section key={place.kind} data-place={place.kind}>
          <PlaceProvider place={place}>
            {(activity ? withActivity : messages).map((content, i, list) => (
              <MessageRow
                key={i}
                m={msg(i + 1, {
                  author: crowded ? user('@auto:1', { display_name: 'Reminders' }) : author,
                  reply_to: crowded
                    ? {
                        author: user('somebody', { display_name: 'A very long display name' }),
                        id: 9,
                        content: 'A long forwarded message with an attachment',
                        deleted: false,
                        forward: null,
                        forwarded: true,
                        has_media: true,
                        mention: true,
                      }
                    : null,
                  created_at: sentAt(i),
                  content,
                  channel_id: null,
                  dm_id: 1,
                  reactions:
                    activity && i < messages.length ? (i ? reactions : reactions.slice(0, 1)) : [],
                  reply_count: activity && i < messages.length ? (i ? 123 : 1) : 0,
                })}
                first={i === 0}
                last={i === list.length - 1}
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
                chip={!inThread}
                canReact={activity}
                canUnreact={activity}
                editing={false}
                on={NO_HANDLERS}
              />
            ))}
            {activity && (
              <>
                <SystemNotice m={msg(6, { kind: 'join' })} divider={null} canReact />
                <SystemNotice m={msg(7, { kind: 'leave' })} divider={null} canReact />
              </>
            )}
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
  // A long quoted name, a forwarded attachment and an automation badge all need room.
  for (const compact of [false, true]) {
    const display = { ...DISPLAY_DEFAULT, compact, compactAvatars: true }
    useDisplay.setState({ display })
    await page.setContent(
      `<!doctype html><style>${css}</style><body>${rows(false, { crowded: true })}`
    )
    for (const [width, zoom] of [
      [320, 1],
      [390, 2],
      [320, 2],
    ]) {
      await page.setViewportSize({ width, height: 900 })
      const results = await page.evaluate(
        vars => {
          for (const [key, value] of Object.entries(vars))
            document.documentElement.style.setProperty(key, value)
          return [...document.querySelectorAll('[data-mid="1"]')].map(row => {
            const text = row.querySelector('.md-p')!.getBoundingClientRect()
            const badge = row.querySelector('[data-automation-chip]')!.getBoundingClientRect()
            const quote = row.querySelector('[data-reply-to]')!
            const preview = quote.querySelector('.preview-row-content')!
            return {
              place: row.closest('section')!.dataset.place,
              overlaps: badge.bottom > text.top && badge.right > text.left,
              quoteOverflow: preview.scrollWidth - preview.clientWidth,
              rowOverflow: row.scrollWidth - row.clientWidth,
            }
          })
        },
        displayVars({ ...display, zoom })
      )
      for (const result of results) {
        const detail = JSON.stringify({ compact, width, zoom, ...result })
        assert(!result.overlaps && result.quoteOverflow <= 1 && result.rowOverflow <= 1, detail)
      }
    }
  }
  // Compare the line boxes even when a notice wraps. The Add shortcut must not add a
  // second layer of padding, or reserve an empty tap target on phones.
  for (const hasTouch of [false, true]) {
    const feed = await browser.newPage({ hasTouch })
    await feed.route('**/*', route => route.abort())
    for (const [width, zoom, compact, compactAvatars = false, text = TEXT.initial] of [
      [760, 1, false],
      [760, 0.5, false],
      [760, 1.5, false],
      [760, 2, false, false, TEXT.min],
      [760, 2, false, false, TEXT.max],
      [320, 1, false],
      [320, 1, true, true],
      [320, 2, false],
      [390, 2, true],
      [390, 2, true, true],
      [320, 2, true],
      [320, 2, true, true],
    ] as const) {
      const display = { ...DISPLAY_DEFAULT, text, zoom, compact, compactAvatars }
      useDisplay.setState({ display })
      await feed.setContent(
        `<!doctype html><style>${css}</style><body>${rows(false, { activity: true })}`
      )
      await feed.setViewportSize({ width, height: 900 })
      const results = await feed.evaluate(vars => {
        for (const [key, value] of Object.entries(vars))
          document.documentElement.style.setProperty(key, value)
        const center = (rect: DOMRect) => rect.top + rect.height / 2
        return [...document.querySelectorAll('[data-reactions], [data-system]')].map(bar => {
          const box = bar.getBoundingClientRect()
          const buttons = [...bar.querySelectorAll(':scope > button')].filter(
            b => b.getClientRects().length
          )
          const thread = bar.querySelector<HTMLElement>('[data-thread-chip]')
          const paragraph = bar.closest('[data-mid]')!.querySelector('.md-p')
          const link = paragraph?.querySelector('a')
          const first = bar.querySelector('[data-reaction-face]')?.getBoundingClientRect()
          const range = document.createRange()
          if (paragraph) range.selectNodeContents(paragraph)
          const section = bar.closest('section')!
          const rect = (sel: string) => section.querySelector(sel)!.getBoundingClientRect()
          const gap = (a: string, b: string) => rect(b).top - rect(a).bottom
          return {
            place: section.dataset.place,
            id: bar.closest('[data-mid]')!.getAttribute('data-mid'),
            notice: bar.hasAttribute('data-system'),
            press: bar.hasAttribute('data-long-press'),
            noticeGap: gap('[data-system="join"] p', '[data-system="leave"] p'),
            // On a very narrow compact row the name and time can precede the body.
            messageGap: gap('[data-mid="4"] .md-p', '[data-mid="5"] .msg-first-line'),
            targetGap: paragraph && box.top - paragraph.getBoundingClientRect().bottom,
            faceGap: paragraph && first && first.top - paragraph.getBoundingClientRect().bottom,
            inkGap: paragraph && first && first.top - range.getBoundingClientRect().bottom,
            linkGap: link && box.top - link.getBoundingClientRect().bottom,
            width: box.width,
            replies: thread?.innerText.trim(),
            label: thread?.getAttribute('aria-label'),
            lines: new Set(buttons.map(b => b.getBoundingClientRect().top)).size,
            buttons: buttons.map(button => {
              const rect = button.getBoundingClientRect()
              const style = getComputedStyle(button)
              const frame = button.querySelector<HTMLElement>('[data-reaction-face]')
              const face = frame && getComputedStyle(frame)
              return {
                reaction: button.hasAttribute('data-reaction'),
                thread: button === thread,
                radius: face?.borderRadius,
                heightOfFace: frame?.getBoundingClientRect().height,
                background: face?.backgroundColor,
                edge: face?.borderColor,
                overlap: buttons.some(other => {
                  const b = other.getBoundingClientRect()
                  // Firefox can round a shared line edge a fraction of a pixel differently.
                  return (
                    other !== button &&
                    Math.min(b.right, rect.right) - Math.max(b.left, rect.left) > 0.01 &&
                    Math.min(b.bottom, rect.bottom) - Math.max(b.top, rect.top) > 0.01
                  )
                }),
                framed:
                  !!face &&
                  face.borderWidth === '1px' &&
                  face.backgroundColor !== 'rgba(0, 0, 0, 0)',
                width: rect.width,
                height: rect.height,
                contained: rect.left >= box.left && rect.right <= box.right,
                clipped:
                  button.scrollWidth > button.clientWidth ||
                  [...button.children].some(
                    child => child instanceof HTMLElement && child.scrollWidth > child.clientWidth
                  ),
                offset: Math.max(
                  bar.hasAttribute('data-system') ? Math.abs(center(rect) - center(box)) : 0,
                  ...[...button.children].map(child =>
                    Math.abs(center(child.getBoundingClientRect()) - center(rect))
                  ),
                  ...(button === thread && frame
                    ? [...frame.children].map(child =>
                        Math.abs(center(child.getBoundingClientRect()) - center(rect))
                      )
                    : [])
                ),
                plain:
                  style.opacity === '1' &&
                  style.backgroundColor === 'rgba(0, 0, 0, 0)' &&
                  style.borderWidth === '0px' &&
                  style.boxShadow === 'none',
              }
            }),
          }
        })
      }, displayVars(display))
      assert.equal(results.length, 10)
      for (const result of results) {
        const detail = JSON.stringify({
          hasTouch,
          text,
          zoom,
          compact,
          compactAvatars,
          viewport: width,
          ...result,
        })
        const short = result.id === '1'
        const notice = result.notice
        if (notice) {
          assert(result.press, detail)
          assert(
            result.messageGap > 0 && Math.abs(result.noticeGap - result.messageGap) <= 0.5,
            detail
          )
        }
        assert.equal(
          result.buttons.length,
          notice ? (hasTouch ? 0 : 1) : short ? 3 : reactions.length + 2,
          detail
        )
        if (!notice) {
          if (result.id === '2') assert(result.linkGap != null && result.linkGap >= -0.01, detail)
          if (short && zoom === 1) {
            assert(result.targetGap !== null && Math.abs(result.targetGap) <= 0.01, detail)
            assert(
              result.faceGap != null && Math.abs(result.faceGap - (hasTouch ? 8 : 0)) <= 0.01,
              detail
            )
            assert(result.inkGap != null && result.inkGap <= (hasTouch ? 11 : 3), detail)
          }
          assert.equal(result.label, short ? '1 reply' : '123 replies', detail)
          assert.equal(
            result.replies,
            result.width < 96 * zoom ? (short ? '1' : '123') : result.label,
            detail
          )
        }
        if (short && (zoom === 1 || width === 760)) assert.equal(result.lines, 1, detail)
        if (!short && !notice && width === 320) assert(result.lines > 1, detail)
        for (const button of result.buttons) {
          assert.equal(button.framed, button.reaction || button.thread, detail)
          assert(!button.overlap, detail)
          if (button.thread) {
            assert.equal(button.radius, result.buttons[0].radius, detail)
            assert.equal(button.heightOfFace, result.buttons[0].heightOfFace, detail)
            if (zoom === 1) {
              assert.equal(button.radius, '8px', detail)
              assert.equal(button.heightOfFace, 28, detail)
            }
            if (!short) {
              assert.equal(button.background, result.buttons[1].background, detail)
              assert.equal(button.edge, result.buttons[1].edge, detail)
            }
          }
          assert(button.plain && button.contained && !button.clipped, detail)
          assert(button.offset <= 0.5, detail)
          if (hasTouch) assert(button.width >= 44 && button.height >= 44, detail)
          if (zoom === 1) assert.equal(button.height, hasTouch ? 44 : notice ? 24 : 28, detail)
        }
      }
    }
    const bar = feed.locator('[data-reactions]').first()
    const picker = bar.locator('[data-add-reaction]')
    await bar.locator('[data-reaction]').first().focus()
    await feed.keyboard.press('Tab')
    assert(
      await picker.evaluate(
        el => el.matches(':focus-visible') && getComputedStyle(el).outlineWidth === '2px'
      )
    )
    await feed.keyboard.press('Tab')
    assert(await bar.locator('[data-thread-chip]').evaluate(el => el.matches(':focus-visible')))
    if (!hasTouch) {
      await picker.hover()
      assert.notEqual(
        await picker.evaluate(el => getComputedStyle(el).backgroundColor),
        'rgba(0, 0, 0, 0)'
      )
    }
    // File previews can have three actions and a separate removal button.
    // Neither it nor an embed menu may cover a link or another tap target.
    const url = 'https://page.example/'
    const title = 'Long preview title '.repeat(4)
    const attachments = renderToStaticMarkup(
      <AccountProvider session={account}>
        <PlaceProvider place={hosted}>
          <MarkdownMessage
            canDelete
            message={msg(5, {
              content: url,
              media: media({ filename: 'Long name for an audio file.mp3', mime: 'audio/mpeg' }),
              embeds: [
                {
                  ord: 0,
                  url,
                  title,
                  site_name: null,
                  description: null,
                  image_url: null,
                  placeholder: null,
                  banner_removed: false,
                  color: null,
                  media_kind: null,
                  video: null,
                },
              ],
              rich_embeds: [
                {
                  title,
                  url,
                  fields: ['Heading', 'Another heading'].map(name => ({
                    name,
                    value: title,
                    inline: true,
                  })),
                },
              ],
            })}
          />
          <MarkdownMessage
            canDelete
            message={msg(6, {
              media: media({
                filename: 'voice-20261228-112233.webm',
                mime: 'audio/webm',
                size: 19500,
              }),
            })}
          />
        </PlaceProvider>
      </AccountProvider>
    )
    await feed.setContent(`<!doctype html><style>${css}</style><body>${attachments}`)
    const layouts = [
      [220, 1],
      [320, 1],
      [390, 1],
      [640, 1],
      [1280, 1],
      [320, 0.5],
      [320, 2],
    ]
    for (const { width, zoom, theme } of layouts.flatMap(([width, zoom]) =>
      ['dark', 'light', 'black'].map(theme => ({ width, zoom, theme }))
    )) {
      await feed.setViewportSize({ width, height: 900 })
      const geometry = await feed.evaluate(
        ({ vars, theme }) => {
          document.documentElement.dataset.theme = theme
          for (const [key, value] of Object.entries(vars))
            document.documentElement.style.setProperty(key, value)
          const boxes = (query: string) =>
            Array.from(document.querySelectorAll(query), el => el.getBoundingClientRect())
          const actions = boxes('button, a, input[type=range]')
          const targets = [...document.querySelectorAll('[data-file-card] :is(button, a)')].map(
            el => {
              const { top, height, width } = el.getBoundingClientRect()
              const { borderRadius, color, backgroundColor } = getComputedStyle(el)
              const icon = el.querySelector('svg')!.getBoundingClientRect().width
              return {
                shape: { width, height, borderRadius, icon },
                tone: { color, backgroundColor },
                center: top + height / 2,
              }
            }
          )
          const seek = boxes('input[type=range]')[0]
          const play = boxes('[aria-label="Play voice message"]')[0]
          const label = document.querySelector('[data-voice-note] span[dir=ltr]')!
          const fields = boxes('[data-rich-embed] .grid > div')
          const overlap = actions.some((a, i) =>
            actions
              .slice(i + 1)
              .some(
                b => a.right > b.left && b.right > a.left && a.bottom > b.top && b.bottom > a.top
              )
          )
          return {
            overlap,
            outside: actions.some(box => box.left < -1 || box.right > innerWidth + 1),
            base: boxes('[data-file-card] [data-tip-text]')[0]?.width,
            labelClipped: label.scrollWidth - label.clientWidth,
            seekOffset: (play.top + play.bottom - seek.top - seek.bottom) / 2,
            seekWidth: seek.width,
            fieldRows: new Set(fields.map(box => box.top)).size,
            targets,
            menus: boxes(
              '[aria-label="Embed options"], [aria-label="Remove embed 1"], [aria-label="Remove attachment"]'
            ).length,
          }
        },
        { vars: displayVars({ ...DISPLAY_DEFAULT, zoom }), theme }
      )
      const detail = JSON.stringify({ hasTouch, width, zoom, theme, ...geometry })
      assert.equal(geometry.menus, 4, detail)
      assert.equal(geometry.targets.length, 3, detail)
      const [play, transcript] = geometry.targets
      assert.deepEqual(play.tone, transcript.tone, detail)
      for (const target of geometry.targets) {
        assert.deepEqual(target.shape, play.shape, detail)
        if (zoom === 1) assert(Math.abs(target.center - play.center) <= 1, detail)
      }
      assert(geometry.base > 0 && !geometry.overlap && !geometry.outside, detail)
      assert(Math.abs(geometry.seekOffset) <= 1 && geometry.seekWidth >= 44, detail)
      assert(geometry.labelClipped <= 1, detail)
      if (width === 640 || width === 220)
        assert.equal(geometry.fieldRows, width === 640 ? 1 : 2, detail)
    }
    await feed.close()
  }
  console.log(
    `${engine.name()} passed mouse and touch reaction, file, voice message and embed layouts, including narrow and zoomed rows`
  )
} finally {
  await browser.close()
  account.store.dispose()
}

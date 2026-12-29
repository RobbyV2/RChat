import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { Overlay, Sheet, SheetGrip, TopDialog } from '../../components/ui'

const attr = (html: string, name: string) => new RegExp(`${name}="([^"]*)"`).exec(html)?.[1]

test('a top dialog is a labelled modal dialog with the shared look and a scrolling body', () => {
  const html = renderToStaticMarkup(
    <TopDialog labelledBy="t" describedBy="d" onCancel={() => {}}>
      <h2 id="t">Open this app?</h2>
    </TopDialog>
  )
  expect(html.startsWith('<dialog')).toBe(true)
  expect(attr(html, 'aria-modal')).toBe('true')
  expect(attr(html, 'aria-labelledby')).toBe('t')
  expect(attr(html, 'aria-describedby')).toBe('d')
  const cls = attr(html, 'class')?.split(' ') ?? []
  expect(cls).toContain('backdrop:bg-scrim/60')
  expect(cls).toContain('w-[calc(100%-2*var(--app-float-edge))]')
  expect(cls).toContain('max-w-sm')
  const body = /<div class="([^"]+)"><h2 id="t">/.exec(html)?.[1].split(' ')
  for (const cls of [
    'min-h-0',
    'flex-auto',
    'overflow-y-auto',
    'overscroll-contain',
    'p-4',
    'max-sm:px-3',
  ])
    expect(body).toContain(cls)
  expect(html).not.toContain('<footer')
})

test('a wide top dialog is 32rem at most', () => {
  const html = renderToStaticMarkup(
    <TopDialog labelledBy="t" wide onCancel={() => {}}>
      x
    </TopDialog>
  )
  expect(attr(html, 'class')?.split(' ')).toContain('max-w-lg')
  const body = /<div class="([^"]+)">x<\/div>/.exec(html)?.[1].split(' ')
  for (const cls of ['flex-auto', 'overflow-y-auto', 'p-4', 'max-sm:px-3', 'flex', 'flex-col'])
    expect(body).toContain(cls)
})

test('top dialog actions stay outside the scrolling body and can scroll on short screens', () => {
  const html = renderToStaticMarkup(
    <TopDialog label="Rule" actions={<button>Save rule</button>} onCancel={() => {}}>
      Rules
    </TopDialog>
  )
  const footer = /Rules<\/div><footer class="([^"]+)"><button>Save rule<\/button><\/footer>/
    .exec(html)?.[1]
    .split(' ')
  for (const cls of ['shrink-0', 'max-h-dvh-35', 'overflow-y-auto', 'px-4', 'py-2', 'max-sm:px-3'])
    expect(footer).toContain(cls)
})

const panelOf = (html: string) => /<div ([^>]*role="(?:dialog|menu)"[^>]*)>/.exec(html)?.[1] ?? ''

test('a sheet is a labelled modal panel over a dim backdrop, on its layer', () => {
  const html = renderToStaticMarkup(
    <Sheet aria-label="Inbox" onClose={() => {}} data-inbox="">
      body
    </Sheet>
  )
  expect(html).toContain(
    'fixed inset-x-0 top-app h-app overflow-clip overscroll-contain *:pointer-events-auto z-top'
  )
  expect(html).toContain('data-backdrop')
  expect(html).toContain('bg-scrim/40')
  const panel = panelOf(html)
  expect(panel).toContain('aria-modal="true"')
  expect(panel).toContain('tabindex="-1"')
  expect(panel).toContain('aria-label="Inbox"')
  expect(panel).toContain('data-inbox=""')
  expect(panel).toContain('absolute inset-x-0 bottom-0')
  expect(panel).toContain('overflow-y-auto overscroll-contain')
  expect(panel).toContain('rounded-t-3xl')
  expect(panel).toContain('data-sheet=""')
  expect(html).toContain('pt-3 pb-2')
  const palette = renderToStaticMarkup(
    <Sheet aria-label="Command palette" layer="palette" onClose={() => {}}>
      body
    </Sheet>
  )
  expect(palette).toContain('z-palette')
})

test('a floating panel sits at its named place and keeps the floating look', () => {
  const html = renderToStaticMarkup(
    <Sheet
      sheet={false}
      aria-label="Inbox"
      float={{ place: 'header-end', backdrop: 'dim' }}
      onClose={() => {}}
    >
      <span>body</span>
    </Sheet>
  )
  const panel = panelOf(html)
  expect(panel).toContain('absolute top-13 right-3 h-popover w-104 max-w-screen-inset rounded-2xl')
  expect(panel).not.toContain('rounded-t-3xl')
  expect(html).not.toContain('pt-3 pb-2')
})

test('the backdrop dims the app area, as a dialog backdrop does', () => {
  const html = renderToStaticMarkup(
    <Sheet aria-label="Pins" onClose={() => {}}>
      body
    </Sheet>
  )
  expect(html).toContain('class="absolute inset-0 bg-scrim/40"')
  expect(html).toContain('top-app h-app')
})

test('every sheet grip captures drags while the body can scroll', () => {
  const plain = renderToStaticMarkup(
    <Sheet role="menu" scroll onClose={() => {}}>
      body
    </Sheet>
  )
  expect(plain).toContain('pt-3 pb-2')
  expect(plain).toContain('data-sheet-grip=""')
  expect(plain).toContain('touch-none')
  expect(panelOf(plain)).not.toContain('touch-none')
  const handle = renderToStaticMarkup(
    <Sheet aria-label="Profile" grip={false} onClose={() => {}}>
      <SheetGrip overBanner />
    </Sheet>
  )
  expect(handle.match(/data-sheet-grip=/g)).toHaveLength(1)
  expect(handle).toContain('absolute top-0 left-1/2 z-raised')
  expect(handle).toContain('touch-none')
})

test('a list sheet reserves 16rem while loading, capped to the visible area', () => {
  const html = renderToStaticMarkup(
    <Sheet aria-label="Pins" height="list" onClose={() => {}}>
      body
    </Sheet>
  )
  expect(panelOf(html)).toContain('min-h-[min(16rem,85%)] max-h-[85%]')
})

test('a floating panel with no backdrop is not modal and leaves the app pressable', () => {
  const html = renderToStaticMarkup(
    <Sheet
      sheet={false}
      aria-label="Inbox"
      float={{ place: 'header-end', backdrop: 'none' }}
      onClose={() => {}}
    >
      body
    </Sheet>
  )
  expect(html).not.toContain('data-backdrop')
  expect(/^<div class="pointer-events-none [^"]*\*:pointer-events-auto/.test(html)).toBe(true)
  expect(panelOf(html)).not.toContain('aria-modal')
  expect(panelOf(html)).not.toContain('tabindex="-1"')
})

test('a sheet menu is not a modal dialog and keeps a long press from selecting', () => {
  const html = renderToStaticMarkup(
    <Sheet role="menu" scroll selectable={false} onClose={() => {}}>
      body
    </Sheet>
  )
  const panel = panelOf(html)
  expect(panel).toContain('role="menu"')
  expect(panel).not.toContain('aria-modal')
  expect(panel).toContain('overflow-y-auto')
  expect(panel).toContain('select-none')
})

test('a clear overlay takes presses without a scrim', () => {
  const html = renderToStaticMarkup(
    <Overlay backdrop="clear" onClose={() => {}}>
      <div>menu</div>
    </Overlay>
  )
  expect(html).toContain('data-backdrop')
  expect(html).not.toContain('bg-scrim')
})

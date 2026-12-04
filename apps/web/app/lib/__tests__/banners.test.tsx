import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { WifiOff } from 'lucide-react'
import { Banner, BannerAction } from '../../components/banner'
import { BANNERS_SHOWN, bannerBook, bannerCount, shownBanners } from '../banners'
import { notAName } from '../names'

describe('the banners a stack shows', () => {
  test('at most two, and the rest wait behind the control until it opens', () => {
    expect(BANNERS_SHOWN).toBe(2)
    expect([0, 1, 2, 3, 5].map(n => bannerCount(n, false))).toEqual([
      { shown: 0, more: 0 },
      { shown: 1, more: 0 },
      { shown: 2, more: 0 },
      { shown: 2, more: 1 },
      { shown: 2, more: 3 },
    ])
    expect(bannerCount(5, true)).toEqual({ shown: 5, more: 0 })
  })

  test('alerts go first, the others keep the order they came in', () => {
    const order = [
      { id: 'sign-in', urgent: false },
      { id: 'backup', urgent: false },
      { id: 'alarm', urgent: true },
    ]
    expect([...shownBanners(order, false)]).toEqual(['alarm', 'sign-in'])
    expect([...shownBanners(order, true)]).toEqual(['alarm', 'sign-in', 'backup'])
  })

  test('the book counts banners as they mount and unmount, and tells who listens', () => {
    const book = bannerBook()
    let heard = 0
    const stop = book.subscribe(() => (heard += 1))
    expect(book.shown('new')).toBe(true)
    const off = ['a', 'b', 'c'].map(id => book.add(id, false))
    expect([book.count(), book.shown('a'), book.shown('b'), book.shown('c')]).toEqual([
      3,
      true,
      true,
      false,
    ])
    const alarm = book.add('d', true)
    expect([book.shown('d'), book.shown('a'), book.shown('b')]).toEqual([true, true, false])
    book.setOpen(true)
    expect(['a', 'b', 'c', 'd'].map(book.shown)).toEqual([true, true, true, true])
    alarm()
    off[2]()
    // Back down to what shows at once: the stack closes.
    expect([book.count(), book.open()]).toEqual([2, false])
    expect(heard).toBe(7)
    stop()
    off[0]()
    expect(heard).toBe(7)
  })
})

describe('a banner', () => {
  test('says its line with its actions, as a status or an alert', () => {
    const html = renderToStaticMarkup(
      <Banner
        tone="notice"
        icon={WifiOff}
        data={{ 'data-connection-lost': '' }}
        actions={<BannerAction onClick={() => {}}>Try again</BannerAction>}
        dismiss={{ label: notAName('Dismiss'), run: () => {} }}
      >
        Connection lost. Reconnecting...
      </Banner>
    )
    expect(html).toContain('role="status"')
    expect(html).toContain('data-banner=""')
    expect(html).toContain('data-connection-lost=""')
    expect(html).toContain('bg-tertiary-container')
    expect(html).toContain('Connection lost. Reconnecting...')
    expect(html).toContain('>Try again</button>')
    expect(html).toContain('aria-label="Dismiss"')
    const alert = renderToStaticMarkup(
      <Banner tone="danger" role="alert">
        Something went wrong
      </Banner>
    )
    expect(alert).toContain('role="alert"')
    expect(alert).toContain('bg-error-container')
  })
})

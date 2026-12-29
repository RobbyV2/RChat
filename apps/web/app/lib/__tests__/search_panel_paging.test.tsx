import { ApiError } from '../api'
import { searchResults } from './helpers/loads'
import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { endOfList, shortSearch } from '../search'
import { SearchView } from '../../components/search_panel'
import type { SearchHit } from '../place/search'
import { user } from './fixtures'

const OLDER = 'Search older messages'

const HIT: SearchHit = {
  key: '1',
  channel: 'general',
  server: 'club',
  ownPlace: false,
  author: null,
  createdAt: 1_700_000_000,
  content: 'we meet at noon',
  own: false,
  forwarded: false,
  file: null,
  onOpen: () => {},
}

const view = (
  q: string,
  {
    loading = false,
    hasMore = true,
    hits = [],
    channels,
  }: {
    loading?: boolean
    hasMore?: boolean
    hits?: SearchHit[]
    channels?: { id: string; name: string }[]
  } = {},
  scrollForMore: ((q: string) => boolean) | null = shortSearch
) =>
  renderToStaticMarkup(
    <SearchView
      channels={channels}
      results={searchResults({ hits, loading, hasMore, pageKey: '0:a' })}
      seed={{ q, n: 0 }}
      scrollForMore={scrollForMore ?? undefined}
      onRun={() => {}}
      onClose={() => {}}
    />
  )

describe('search filters and results', () => {
  test('author and channel have stable labels and aligned dates can wrap', () => {
    const name = 'garden'.repeat(30)
    const html = view('', { channels: [{ id: '1', name }] })
    expect(html).toMatch(/<input[^>]*aria-label="Filter by author"[^>]*min-w-0 flex-1 basis-28/)
    expect(html).toMatch(/<select[^>]*aria-label="Filter by channel"[^>]*min-w-0 flex-1 basis-28/)
    expect(html).toContain(`in: #${name}`)
    expect(
      html.match(
        /<label[^>]*><span[^>]*flex-wrap[^>]*><span class="w-10">(?:before|after)<\/span><input type="date"[^>]*max-w-full/g
      )
    ).toHaveLength(2)
    expect(view('')).not.toContain('Filter by channel')
    expect(view('')).not.toContain('aria-label="Search results"')
  })

  test('a result keeps the avatar with its name and lets metadata wrap before the preview', () => {
    const display = 'Display'.repeat(20)
    const file = 'file'.repeat(40) + '.txt'
    const hit: SearchHit = {
      ...HIT,
      author: { kind: 'account', user: user('alice', { display_name: display }), server: 'club' },
      forwarded: true,
      file,
    }
    const html = view('noon', { hits: [hit] })
    const rows = html.slice(html.indexOf('<ul aria-label="Search results"'))
    expect(rows).toContain('<li>')
    expect(rows).toMatch(/<button[^>]*aria-labelledby="[^"]+"[^>]*focus-visible:outline-2/)
    expect(rows).toMatch(
      /flex-wrap[^>]*><div[^>]*flex-nowrap[^>]*max-w-full"><button[^>]*tabindex="-1"/
    )
    expect(rows).toContain(`data-tooltip="${display} (alice)"`)
    expect(rows).toMatch(
      /<time[^>]*max-w-full[^>]*wrap-anywhere[^>]*tabular-nums[^]*data-forwarded-tag/
    )
    expect(rows).toMatch(/h-lh shrink-0 items-center"><svg[^>]*lucide-file-text/)
    expect(rows).toContain(`class="min-w-0 wrap-anywhere">${file}</span>`)
    const hidden = view('noon', { hits: [{ ...hit, fileSpoiler: true }] })
    expect(hidden).toContain('Reveal spoiler attachment')
    expect(hidden).not.toContain(file)
  })

  test('partial locations never show an orphan divider or an incorrect channel marker', () => {
    const row = (channel: string, server: string) =>
      view('noon', { hits: [{ ...HIT, channel, server, file: '' }] }).split(
        'preview-row-content'
      )[1]
    expect(row('general', 'club')).toContain('>·</span>')
    expect(row('general', '')).toContain('lucide-hash')
    expect(row('general', '')).not.toContain('>·</span>')
    expect(row('', 'club')).toContain('lucide-server')
    expect(row('', 'club')).not.toContain('lucide-hash')
    expect(row('', 'club')).not.toContain('>·</span>')
    expect(row('', '')).toContain('Open message')
    expect(row('', '')).toContain('>Attachment</span>')
  })
})

describe('search panel paging', () => {
  test('enlarged filters can scroll without pushing the results off screen', () => {
    const html = view('meeting notes', { hits: [HIT] })
    expect(html).toMatch(
      /<div class="[^"]*max-h-dvh-50[^"]*overflow-y-auto"><input[^>]*data-message-search/
    )
    expect(html).toMatch(/anchor-none flex-1 overflow-y-auto[^]*we meet at noon/)
  })

  test('a first page that fails says so with a way to ask again, and a later one under the hits', () => {
    const failure = new ApiError('Busy', 503)
    const draw = (hits: SearchHit[]) =>
      renderToStaticMarkup(
        <SearchView
          channels={undefined}
          results={searchResults({ hits, hasMore: true, failure })}
          seed={{ q: 'weekly', n: 0 }}
          onRun={() => {}}
          onClose={() => {}}
        />
      )
    const first = draw([])
    expect(first).toContain('Could not load results.')
    expect(first).toContain('Try again')
    expect(first).not.toContain('No results.')
    const later = draw([HIT])
    expect(later).toContain('Could not load more results.')
    expect(later).toContain('Try again')
    expect(later).not.toContain('Could not load results.')
  })

  test('an empty page shows no final message while it has a continuation', () => {
    expect(view('meeting notes', { hasMore: true })).not.toContain('No results.')
    expect(view('meeting notes', { hasMore: false })).toContain('No results.')
  })

  test('short text offers older messages at the end of the list', () => {
    const offer = new RegExp(`<button type="button"[^>]*>${OLDER}</button>`)
    expect(offer.test(view('we'))).toBe(true)
  })

  test('a first page that is loading shows placeholders and no footer', () => {
    for (const html of [view('we', { loading: true }), view('weekly', { loading: true })]) {
      expect(html).toContain('data-skeleton="messages"')
      expect(html).not.toContain('Searching')
      expect(html).not.toContain(OLDER)
    }
    expect(view('we', { loading: true, hits: [HIT] })).not.toContain('data-skeleton')
  })

  test('no offer while a page loads, after the last page, for longer text, or where pages load on sight', () => {
    expect(view('we', { loading: true })).not.toContain(OLDER)
    expect(view('we', { hasMore: false })).not.toContain(OLDER)
    expect(view('weekly')).not.toContain(OLDER)
    expect(view('we', {}, null)).not.toContain(OLDER)
  })
})

describe('end of the search list', () => {
  test('the list has no scroll anchoring, so a page that lands never scrolls it toward the end', () => {
    const list = /class="(?=[^"]*overflow-y-auto)[^"]*anchor-none/
    expect(list.test(view('we'))).toBe(true)
  })

  test('the end of the list clears the bottom safe area of a home-screen app', () => {
    const list =
      /overflow-y-auto[^"]*"><div class="[^"]*pb-\[max\(var\(--space-sm\),env\(safe-area-inset-bottom\)\)\]/
    expect(list.test(view('we'))).toBe(true)
  })

  test('for short text the end of the list keeps its height while a page loads', () => {
    const footer = (html: string) =>
      /<div class="([^"]*)"><(?:button|p)[^>]*>(Search older messages|Searching)</.exec(html)
    const idle = footer(view('we', { hits: [HIT] }))
    const busy = footer(view('we', { loading: true, hits: [HIT] }))
    expect(idle?.[2]).toBe('Search older messages')
    expect(busy?.[2]).toBe('Searching')
    expect(/\bh-\d+\b/.test(idle?.[1] ?? '')).toBe(true)
    expect(busy?.[1]).toBe(idle?.[1] ?? '')
  })

  test('for short text a page whose end shows at once loads nothing until the member scrolls', () => {
    const end = endOfList()
    expect(end.sight(true, 'p0', true)).toBe(false)
    expect(end.scroll(40, 'p0', true)).toBe(true)
    expect(end.sight(true, 'p1', true)).toBe(false)
  })

  test('for short text one scroll loads at most one page', () => {
    const end = endOfList()
    expect(end.sight(false, 'p0', true)).toBe(false)
    expect(end.scroll(1400, 'p0', true)).toBe(false)
    expect(end.sight(true, 'p0', true)).toBe(true)
    expect(end.sight(true, 'p0', true)).toBe(false)
    expect(end.scroll(1410, 'p0', true)).toBe(false)
    for (const page of ['p1', 'p1', 'p1']) expect(end.sight(true, page, true)).toBe(false)
  })

  test('for short text each later page needs another scroll toward the end', () => {
    const end = endOfList()
    end.sight(false, 'p0', true)
    end.scroll(1400, 'p0', true)
    expect(end.sight(true, 'p0', true)).toBe(true)
    expect(end.sight(true, 'p1', true)).toBe(false)
    expect(end.scroll(1396, 'p1', true)).toBe(false)
    expect(end.scroll(1300, 'p1', true)).toBe(false)
    expect(end.scroll(1400, 'p1', true)).toBe(true)
    expect(end.scroll(1404, 'p1', true)).toBe(false)
    expect(end.sight(true, 'p2', true)).toBe(false)
    expect(end.sight(false, 'p2', true)).toBe(false)
    expect(end.scroll(1500, 'p2', true)).toBe(false)
    expect(end.sight(true, 'p2', true)).toBe(true)
    expect(end.sight(true, 'p3', true)).toBe(false)
  })

  test('longer text loads the next page whenever the end comes into view', () => {
    const end = endOfList()
    expect(end.sight(true, 'p0', false)).toBe(true)
    expect(end.sight(true, 'p1', false)).toBe(true)
    expect(end.sight(true, 'p1', false)).toBe(true)
    expect(end.scroll(400, 'p1', false)).toBe(false)
  })
})

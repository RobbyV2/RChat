import { describe, expect, test } from 'bun:test'
import cases from '../../../../../assets/search_cases.json'
import { matches, words } from '../local_search'
import { mentionsUser } from '../mentions'
import { LOCAL } from '../p2p/limits'
import { searchParams } from '../search'
import {
  EXCLUSIONS_MAX,
  narrows,
  parseSearch,
  queryChips,
  type Days,
  type SearchQuery,
} from '../search_query'

const utc: Days = {
  today: cases.today,
  start: date => {
    const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date)
    return m ? Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])) / 1000 : null
  },
}

interface Corpus {
  id: string
  author: string
  channel: string
  text: string
  at: number
  pinned?: boolean
  poll?: boolean
  mime?: string
}

const corpus = cases.messages as Corpus[]

// What the instance is asked for: its request filters, with the channel by name.
const asked = (q: SearchQuery) => {
  const p = searchParams(
    {
      q: q.text,
      from: q.from ?? '',
      channelId: null,
      hasFile: false,
      beforeTs: q.beforeTs,
      afterTs: q.afterTs,
      narrow: q.narrow,
    },
    null,
    null
  )
  const out: Record<string, unknown> = q.in === null ? {} : { channel: q.in }
  for (const [k, v] of Object.entries(p)) if (v !== undefined) out[k] = v
  return out
}

// The search a device runs over what it stores: its words, then the filters.
const found = (q: SearchQuery) => {
  const query = words(q.text, LOCAL.search)
  return corpus
    .filter(
      m =>
        matches(m.text, query, LOCAL.search) &&
        (q.from === null || m.author === q.from) &&
        (q.in === null || m.channel === q.in) &&
        (q.beforeTs === null || m.at < q.beforeTs) &&
        (q.afterTs === null || m.at > q.afterTs) &&
        narrows(q.narrow, {
          text: m.text,
          by: name => m.author === name,
          mentions: name => mentionsUser(m.text, name),
          mimes: m.mime ? [m.mime] : [],
          pinned: !!m.pinned,
          poll: !!m.poll,
        })
    )
    .map(m => m.id)
}

describe('search operators', () => {
  for (const c of cases.cases)
    test(c.q, () => {
      const q = parseSearch(c.q, utc)
      expect(asked(q)).toEqual(c.params)
      expect(found(q).sort()).toEqual([...c.ids].sort())
      expect(q.invalid).toEqual(c.invalid ?? [])
    })

  test('an exclusion list stops at the cap', () => {
    const q = parseSearch(Array.from({ length: 15 }, (_, i) => `-w${i}`).join(' '), utc)
    expect(q.narrow.not.length).toBe(EXCLUSIONS_MAX)
  })

  test('a lone dash and a word with a colon stay words', () => {
    const q = parseSearch('- http://a.example note:this', utc)
    expect(q.text).toBe('- http://a.example note:this')
    expect(q.invalid).toEqual([])
  })

  test('bad dates and kinds apply nothing', () => {
    const q = parseSearch('before:2026-02-30 has:gif pinned:maybe', utc)
    expect(q.beforeTs).toBeNull()
    expect(q.narrow.has).toEqual([])
    expect(q.narrow.pinned).toBeNull()
    expect(q.invalid).toEqual(['before:2026-02-30', 'has:gif', 'pinned:maybe'])
  })

  test('an invalid repeat leaves the last valid search filter in effect', () => {
    const text = 'in:#general in:# mentions:@ana mentions:@ pinned:no pinned:maybe'
    const q = parseSearch(text, utc)
    expect(asked(q)).toEqual({ channel: 'general', mentions: 'ana', pinned: false })
    expect(found(q)).toEqual(['bob_draft'])
    expect(q.invalid).toEqual(['in:#', 'mentions:@', 'pinned:maybe'])
    const chips = queryChips(text, q)
    expect(chips.filter(c => c.invalid).map(c => c.label)).toEqual(q.invalid)
    expect(chips.filter(c => !c.invalid).map(c => c.label)).toEqual([
      'in:#general',
      'mentions:@ana',
      'pinned:no',
    ])
    expect(asked(parseSearch(text + ' in:random mentions:pat pinned:yes', utc))).toEqual({
      channel: 'random',
      mentions: 'pat',
      pinned: true,
    })
  })

  test('chips list operators and drop one at a time', () => {
    const text = 'hello from:bob -draft has:image'
    const chips = queryChips(text, parseSearch(text, utc))
    expect(chips.map(c => c.label)).toEqual(['from:bob', '-draft', 'has:image'])
    expect(chips[0].without).toBe('hello -draft has:image')
  })
})

import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { Blocks, InviteBlocks } from '../../components/server_browser/blocks'
import { ServerPreviewEditor } from '../../components/server_browser/editor'
import { AccountProvider } from '../client/react'
import { constant } from '../place/live'
import { HostedServer } from '../place/place'
import { PlaceProvider } from '../place/react'
import { cardWrite, hostedAboutPatch, NO_ABOUT, p2pAbout } from '../server_about'
import { add, candidate, changeBlock, withAudience } from '../server_browser/draft'
import {
  defaultLayout,
  initialPreview,
  moveBlock,
  nextPreview,
  parseLayout,
  publicLayout,
  sameLayout,
  visibleBlocks,
  type PreviewFacts,
  type PreviewLayout,
} from '../server_browser/preview'
import { resize, sizeOf } from '../server_browser/size'
import { Perm } from '../types'
import { me, serverAnswer, summary } from './fixtures'
import { testAccount } from './test_account'

const layout: PreviewLayout = {
  v: 1,
  blocks: [
    { kind: 'about', audience: 'invite', size: 'small' },
    { kind: 'topics', audience: 'invite', size: 'small', tags: ['Tea'] },
    { kind: 'events', audience: 'members' },
    { kind: 'channel', audience: 'members', id: '2', size: 'small' },
    { kind: 'online', audience: 'members', size: 'small' },
  ],
}

test('default widths stay v1 compatible and changing the width is a revisioned edit', () => {
  const [about] = defaultLayout.blocks
  expect(sizeOf(about)).toBe('wide')
  const explicit = changeBlock(defaultLayout, about, { ...about, size: 'wide' })
  expect(sameLayout(explicit, defaultLayout)).toBe(true)
  const small = resize(about, 'small')
  const draft = changeBlock(defaultLayout, about, small)
  expect(sameLayout(draft, defaultLayout)).toBe(false)
  expect(resize(small, 'wide')).toEqual(about)
  expect(candidate(moveBlock(draft, 'about', 1))?.blocks[1]).toEqual(small)
  const next = nextPreview(undefined, { before: initialPreview, layout: draft })
  expect(next).toEqual({ revision: 1, layout: draft })
  expect(() =>
    nextPreview(next, { before: { revision: 1, layout: defaultLayout }, layout })
  ).toThrow('Reload')
  expect(add(defaultLayout, 'events', []).blocks[2]).toEqual({
    kind: 'events',
    audience: 'members',
  })
  expect(withAudience(layout.blocks[2], 'invite').audience).toBe('members')
})

test('a width never grants another slot, event metadata or invite visibility', () => {
  expect(parseLayout(layout)).toEqual(layout)
  for (const blocks of [
    [{ ...layout.blocks[0], size: 'giant' }],
    [{ ...layout.blocks[2], size: null }],
    [{ ...layout.blocks[2], audience: 'invite' }],
    [{ ...layout.blocks[2], title: 'Injected' }],
    [{ ...layout.blocks[2], id: '2' }],
    [layout.blocks[2], { ...layout.blocks[2], size: 'small' }],
    [layout.blocks[3], { ...layout.blocks[3], size: 'wide' }],
  ])
    expect(parseLayout({ v: 1, blocks })).toBeNull()
  const edit = { before: initialPreview, layout }
  expect(hostedAboutPatch({ preview: edit })).toEqual({ preview: { revision: 0, layout } })
  const write = cardWrite(NO_ABOUT, edit, publicLayout)
  expect(write.preview.layout.blocks).toEqual(layout.blocks.slice(0, 2))
  expect(write.members?.layout).toEqual(layout)
  const record = { preview: { ...write.preview, members: 'reference' } }
  expect(p2pAbout(record).preview).toEqual(write.preview)
  expect(p2pAbout(record, write.members).preview?.layout).toEqual(layout)
  const mismatched = { ...layout, blocks: layout.blocks.map(block => resize(block, 'wide')) }
  expect(p2pAbout(record, { v: 1, layout: mismatched }).partial).toBe(true)
})

test('the same width applies to every kind without changing its audience or payload', () => {
  const rows: PreviewLayout['blocks'] = [
    ...layout.blocks,
    { kind: 'voice', audience: 'members' },
    { kind: 'members', audience: 'members' },
    { kind: 'note', audience: 'invite', text: 'Bring tea' },
  ]
  for (const block of rows) {
    const wide = resize(block, 'wide')
    const small = resize(wide, 'small')
    expect(small).toEqual({ ...wide, size: 'small' })
    expect(parseLayout({ v: 1, blocks: [small] })?.blocks[0]).toEqual(small)
    expect(resize(small, 'wide')).toEqual(wide)
  }
})

test('member and invite cards keep width and order after filtering inaccessible blocks', () => {
  let schedules = 0
  const facts: PreviewFacts = {
    description: 'Book club',
    channels: new Map(),
    voice: 0,
    counts: { members: 10, online: 4 },
    schedule: () => {
      ++schedules
      return constant({ title: 'Monthly reading', startsAt: 1_800_000_000, channel: '3' })
    },
  }
  const filters = (text: string) => text
  const guest = visibleBlocks(layout, facts, 'invite', filters)
  expect(schedules).toBe(0)
  expect(guest.map(b => b.kind)).toEqual(['about', 'topics'])
  const rendered = renderToStaticMarkup(
    <InviteBlocks layout={layout} description={facts.description} />
  )
  expect(rendered.match(/col-span-1/g)).toHaveLength(2)
  expect(rendered).not.toContain('Monthly reading')
  expect(rendered).not.toContain('4 online')
  const shown = visibleBlocks(layout, facts, 'members', filters)
  const member = renderToStaticMarkup(<Blocks blocks={shown} jump={() => {}} />)
  expect(schedules).toBe(1)
  expect(member.match(/col-span-1/g)).toHaveLength(3)
  expect(member.match(/col-span-2/g)).toHaveLength(1)
  expect(member.indexOf('Monthly reading')).toBeGreaterThan(member.indexOf('Tea'))
  expect(member.indexOf('4 online')).toBeGreaterThan(member.indexOf('Monthly reading'))
  expect(member).toContain('dateTime="2027-01-15T08:00:00.000Z"')
  const none = visibleBlocks(
    { v: 1, blocks: [layout.blocks[2]] },
    { ...facts, schedule: () => constant(null) },
    'members',
    filters
  )
  expect(renderToStaticMarkup(<Blocks blocks={none} />)).not.toContain('col-span-')
})

test('the manager can choose a width for each section and add a scheduled event', () => {
  const account = testAccount('alice')
  account.store.setState({
    me: me('alice', { servers: [summary('club', { is_admin: true })] }),
    servers: { club: serverAnswer('club', { my_perms: Perm.ManageServer }) },
  })
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <PlaceProvider place={HostedServer.open(account, 'club')}>
        <ServerPreviewEditor />
      </PlaceProvider>
    </AccountProvider>
  )
  expect(html).toContain('aria-label="Description width"')
  expect(html).toContain('aria-label="Online now width"')
  expect(html).toContain('Small')
  expect(html).toContain('Wide')
  expect(html).toContain('Next event')
})

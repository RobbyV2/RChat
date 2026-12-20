import { describe, expect, test } from 'bun:test'
import { AclWorld, devOwner, TestReplica } from './p2p_acl_world'
import { AGREED } from '../p2p/limits'
import { joinWithCode, makeMember, pump, type Member } from './p2p_server_net'
import { Hub, ManualClock } from './p2p_net'
import { CHANNELS, P } from '../p2p/acl/rules'
import { CATEGORIES_MAX, SEPARATORS_MAX } from '../p2p/acl/summary'
import { categoriesOf, chcatsOf, separatorsOf } from '../p2p/acl/summary_oracle'
import { loadPerms } from './helpers/perms'
import { roomGroups } from '../categories'

// Categories in P2P rooms: the `category`, `chcat` and `chsep` registers, who may write them,
// and the writers that copy a category's overwrites to the channels that follow it.

const world = () => {
  const w = new AclWorld({ model: false, agreed: AGREED })
  w.genesis('O1', ['O'])
  w.channel('O1')
  return w
}
const join = (w: AclWorld, dev: string) => {
  w.ok('O1', 'add', { to: devOwner(dev) })
  return w.ok(dev, 'join')
}
const F = (w: AclWorld) => w.state().facts

describe('the category and chcat registers', () => {
  test('owners and Manage channels holders write them; others and malformed writes count for nothing, without a strike', () => {
    const w = world()
    const MGR = w.ok('O1', 'role_create', { pos: 5, bits: CHANNELS }).id
    for (const d of ['A1', 'B1']) join(w, d)
    w.ok('O1', 'assign', { to: 'A', role: MGR })
    const name = () => F(w).categories.get('k1')?.name ?? null
    const rows: [string, string, Record<string, unknown>, string | null][] = [
      ['the owner', 'O1', { id: 'k1', name: 'Team', pos: 0 }, 'Team'],
      ['a channel manager', 'A1', { id: 'k1', name: 'Crew', pos: 1 }, 'Crew'],
      ['a member without Manage channels', 'B1', { id: 'k1', name: 'Mine', pos: 0 }, 'Crew'],
      ['a malformed name', 'A1', { id: 'k1', name: 7, pos: 0 }, 'Crew'],
      ['a malformed place', 'A1', { id: 'k1', name: 'Bad', pos: 0.5 }, 'Crew'],
    ]
    for (const [what, dev, c, want] of rows) {
      expect([what, w.act(dev, 'category', c).v.s]).toEqual([what, 'A'])
      expect([what, name()]).toEqual([what, want])
    }
    const placed = () => F(w).chcats.get('c0') ?? null
    w.ok('A1', 'chcat', { ch: 'c0', cat: 'k1', sync: true })
    expect(placed()).toMatchObject({ cat: 'k1', sync: true })
    w.ok('B1', 'chcat', { ch: 'c0', cat: null, sync: false })
    w.ok('A1', 'chcat', { ch: 'c0', cat: 5, sync: false })
    expect(placed()).toMatchObject({ cat: 'k1', sync: true })
    w.ok('O1', 'chcat', { ch: 'c0', cat: null, sync: false })
    expect(placed()).toMatchObject({ cat: null, sync: false })
  })

  test('a write whose author loses Manage channels at the same moment does not count, in every order', () => {
    const w = world()
    const MGR = w.ok('O1', 'role_create', { pos: 5, bits: CHANNELS }).id
    join(w, 'A1')
    w.ok('O1', 'assign', { to: 'A', role: MGR })
    w.ok('O1', 'category', { id: 'k1', name: 'Team', pos: 0 })
    const P0 = w.heads()
    w.ok('O1', 'role_bits', { role: MGR, bit: CHANNELS, on: false }, { ap: P0 })
    w.ok('A1', 'category', { id: 'k1', name: 'Mine', pos: 0 }, { ap: P0 })
    expect(F(w).categories.get('k1')?.name).toBe('Team')
    const r = new TestReplica(AGREED)
    for (const e of [...w.all].reverse()) r.receive(e)
    expect(r.state().facts.categories.get('k1')?.name).toBe('Team')
  })

  test("an id a channel has, before or after, is never a category: its overwrites stay the channel's", () => {
    const w = world()
    w.ok('O1', 'category', { id: 'c0', name: 'Fake', pos: 0 })
    expect(F(w).categories.get('c0')).toBeUndefined()
    w.ok('O1', 'category', { id: 'k1', name: 'Team', pos: 0 })
    expect(F(w).categories.get('k1')?.name).toBe('Team')
    w.channel('O1', 'k1')
    expect(F(w).categories.get('k1')).toBeUndefined()
    expect(categoriesOf(F(w))).toEqual({})
  })

  test('a category deleted at the same moment as it is renamed stays deleted', () => {
    const w = world()
    w.ok('O1', 'category', { id: 'k1', name: 'Team', pos: 0 })
    const P0 = w.heads()
    w.ok('O1', 'category', { id: 'k1', name: 'Crew', pos: 0 }, { ap: P0 })
    w.ok('O1', 'category', { id: 'k1', name: 'Team', pos: 0, gone: true }, { ap: P0 })
    expect(F(w).categories.get('k1')?.gone).toBe(true)
    expect(categoriesOf(F(w)).k1).toBeUndefined()
  })

  test('the room shows the 50 lowest live categories and keeps fields it does not know', () => {
    const w = world()
    w.ok('O1', 'category', { id: 'k9', name: 'c9', pos: 4, style: 'dots', look: 'x' })
    w.ok('O1', 'category', { id: 'k8', name: 'c8', pos: 3, style: 'stars' })
    w.ok('O1', 'chcat', { ch: 'c0', cat: 'k9', sync: false, note: 'x' })
    expect(categoriesOf(F(w)).k9).toEqual({
      name: 'c9',
      pos: 4,
      style: 'dots',
      extra: { look: 'x' },
    })
    expect(categoriesOf(F(w)).k8).toEqual({ name: 'c8', pos: 3, extra: { style: 'stars' } })
    expect(chcatsOf(F(w)).c0).toEqual({ cat: 'k9', sync: false, extra: { note: 'x' } })
    const many = new Map<string, Record<string, unknown>>()
    for (let i = 0; i <= CATEGORIES_MAX + 1; i++)
      many.set(`k${i}`, { id: `k${i}`, name: `c${i}`, pos: CATEGORIES_MAX + 1 - i })
    many.set('k3', { id: 'k3', name: 'c3', pos: 0, gone: true })
    const shown = categoriesOf({ ...F(w), categories: many } as ReturnType<typeof F>)
    expect(Object.keys(shown)).toHaveLength(CATEGORIES_MAX)
    expect(shown.k3).toBeUndefined()
    expect(shown.k0).toBeUndefined()
    expect(shown.k1).not.toBeUndefined()
  })
})

describe('the chsep register', () => {
  test('owners and Manage channels holders write it; others and malformed writes count for nothing, without a strike', () => {
    const w = world()
    const MGR = w.ok('O1', 'role_create', { pos: 5, bits: CHANNELS }).id
    for (const d of ['A1', 'B1']) join(w, d)
    w.ok('O1', 'assign', { to: 'A', role: MGR })
    const label = () => F(w).chseps.get('p1')?.label ?? null
    const rows: [string, string, Record<string, unknown>, string | null][] = [
      ['the owner', 'O1', { id: 'p1', label: '\u27a4 news', pos: 0 }, '\u27a4 news'],
      ['a channel manager', 'A1', { id: 'p1', label: 'News', pos: 1.5, cat: null }, 'News'],
      ['a member without Manage channels', 'B1', { id: 'p1', label: 'Mine', pos: 0 }, 'News'],
      ['a malformed label', 'A1', { id: 'p1', label: 7, pos: 0 }, 'News'],
      ['a malformed place', 'A1', { id: 'p1', label: 'Bad', pos: 'top' }, 'News'],
      ['a missing place', 'A1', { id: 'p1', label: 'Bad', pos: null }, 'News'],
    ]
    for (const [what, dev, c, want] of rows) {
      expect([what, w.act(dev, 'chsep', c).v.s]).toEqual([what, 'A'])
      expect([what, label()]).toEqual([what, want])
    }
    w.ok('A1', 'chsep', { id: 'p2', label: '', pos: 2, cat: 5, style: 'wavy', note: 1 })
    expect(separatorsOf(F(w))).toEqual({
      p1: { label: 'News', cat: null, pos: 1.5 },
      p2: { label: '', cat: null, pos: 2, extra: { style: 'wavy', note: 1 } },
    })
  })

  test('a separator deleted at the same moment as it is edited stays deleted', () => {
    const w = world()
    w.ok('O1', 'chsep', { id: 'p1', label: 'News', pos: 0 })
    const P0 = w.heads()
    w.ok('O1', 'chsep', { id: 'p1', label: 'Later', pos: 0 }, { ap: P0 })
    w.ok('O1', 'chsep', { id: 'p1', label: 'News', pos: 0, gone: true }, { ap: P0 })
    expect(F(w).chseps.get('p1')?.gone).toBe(true)
    expect(separatorsOf(F(w))).toEqual({})
  })

  test('a write whose author loses Manage channels at the same moment does not count', () => {
    const w = world()
    const MGR = w.ok('O1', 'role_create', { pos: 5, bits: CHANNELS }).id
    join(w, 'A1')
    w.ok('O1', 'assign', { to: 'A', role: MGR })
    w.ok('O1', 'chsep', { id: 'p1', label: 'News', pos: 0 })
    const P0 = w.heads()
    w.ok('O1', 'role_bits', { role: MGR, bit: CHANNELS, on: false }, { ap: P0 })
    w.ok('A1', 'chsep', { id: 'p1', label: 'Mine', pos: 0 }, { ap: P0 })
    expect(F(w).chseps.get('p1')?.label).toBe('News')
  })

  test('the room shows the 50 lowest live separators', () => {
    const w = world()
    const many = new Map<string, Record<string, unknown>>()
    for (let i = 0; i <= SEPARATORS_MAX + 1; i++)
      many.set(`p${i}`, { id: `p${i}`, label: `s${i}`, pos: SEPARATORS_MAX + 1 - i })
    many.set('p3', { id: 'p3', label: 's3', pos: 0, gone: true })
    const shown = separatorsOf({ ...F(w), chseps: many } as ReturnType<typeof F>)
    expect(Object.keys(shown)).toHaveLength(SEPARATORS_MAX)
    expect(shown.p3).toBeUndefined()
    expect(shown.p0).toBeUndefined()
  })
})

const two = async () => {
  await loadPerms()
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  const room = await a.servers.create('Club')
  await joinWithCode(clock, a, room, b)
  return { clock, a, b, room }
}

const overOf = (m: Member, room: string, ch: string) => m.servers.sumOf(room).overwrites?.[ch] ?? {}

describe('categories in the app', () => {
  test('a room manager orders categories and moves channels and separators for both members', async () => {
    const { clock, a, b, room } = await two()
    const first = await a.servers.categories.createCategory(room, 'First')
    const last = await a.servers.categories.createCategory(room, 'Last')
    const voice = await a.servers.addChannelIn(room, 'Voice', first, { kind: 'voice' })
    await a.servers.emitter.editChannel(room, voice, { userLimit: 3 })
    const text = await a.servers.addChannelIn(room, 'Text', first)
    const sep = await a.servers.categories.createSeparator(room, 'Break', 'dots', first)
    const items = (m: Member, cat: string) =>
      roomGroups(m.servers.views.view(room)!, true)
        .categories.find(g => g.category.id === cat)
        ?.items.map(i => (i.kind === 'channel' ? i.channel.id : i.separator.id))
    await a.servers.categories.moveInList(room, {
      kind: 'separator',
      key: sep,
      category: first,
      index: 1,
    })
    expect(items(a, first)).toEqual([voice, sep, text])
    await a.servers.categories.moveInList(room, {
      kind: 'channel',
      key: text,
      category: first,
      index: 0,
    })
    expect(items(a, first)).toEqual([text, voice, sep])
    expect(a.servers.sumOf(room).chcats[text].sync).toBe(true)
    await a.servers.categories.moveInList(room, { kind: 'category', key: last, index: 0 })
    await a.servers.categories.moveInList(room, {
      kind: 'channel',
      key: voice,
      category: last,
      index: 0,
    })
    await pump(clock, () => items(b, last)?.[0] === voice, 'both see the move')
    expect(items(b, first)).toEqual([text, sep])
    expect(b.servers.views.view(room)!.categories.map(c => c.id)).toEqual([last, first])
    expect(b.servers.views.view(room)!.channels.find(c => c.id === voice)).toMatchObject({
      cat: last,
      sync: false,
      userLimit: 3,
    })
    const refusal = await b.servers.categories
      .moveInList(room, { kind: 'category', key: first, index: 0 })
      .then(
        () => '',
        (error: Error) => error.message
      )
    expect(refusal).toContain('manage channels')
  })

  test('channels made in a category copy its overwrites and follow them until moved or edited', async () => {
    const { clock, a, b, room } = await two()
    const bob = `u:${b.node.ik}`
    const team = await a.servers.categories.createCategory(room, '  Team  ')
    await a.servers.setCategoryOverwrite(room, team, bob, P.ViewChannel, 0)
    const plans = await a.servers.addChannelIn(room, 'plans', team)
    const secret = await a.servers.addChannelIn(room, 'secret', team, { restrictView: true })
    expect(overOf(a, room, plans)[bob]).toEqual({ allow: P.ViewChannel, deny: 0 })
    expect(overOf(a, room, secret)).toEqual({})
    await pump(
      clock,
      () => Boolean(b.servers.sumOf(room).chcats[plans]),
      'bob receives the placement'
    )
    const seen = b.servers.views.view(room)!
    expect(seen.categories[0]).toMatchObject({ id: team, name: 'Team' })
    expect(seen.channels.find(c => c.id === plans)).toMatchObject({ cat: team, sync: true })
    expect(a.servers.views.view(room)!.channels.find(c => c.id === secret)).toMatchObject({
      cat: team,
      sync: false,
    })
    await a.servers.setCategoryOverwrite(room, team, bob, P.ViewChannel | P.SendMessages, 0)
    expect(overOf(a, room, plans)[bob]?.allow).toBe(P.ViewChannel | P.SendMessages)
    expect(overOf(a, room, secret)).toEqual({})
    await a.servers.setOverwrite(room, plans, bob, P.ViewChannel, P.SendMessages)
    expect(a.servers.sumOf(room).chcats[plans]).toMatchObject({ cat: team, sync: false })
    await a.servers.setCategoryOverwrite(room, team, bob, 0, 0)
    expect(overOf(a, room, plans)[bob]).toEqual({ allow: P.ViewChannel, deny: P.SendMessages })
    expect(a.servers.categories.syncWidens(room, plans)).toEqual([bob])
    await a.servers.setCategoryOverwrite(room, team, bob, 0, P.ViewChannel)
    expect(a.servers.categories.syncWidens(room, plans)).toEqual([])
    await a.servers.setCategoryOverwrite(room, team, bob, P.ViewChannel | P.SendMessages, 0)
    expect(a.servers.categories.syncWidens(room, plans)).toEqual([bob])
    await a.servers.categories.syncChannel(room, plans)
    expect(overOf(a, room, plans)[bob]).toEqual({
      allow: P.ViewChannel | P.SendMessages,
      deny: 0,
    })
    expect(a.servers.sumOf(room).chcats[plans]).toMatchObject({ cat: team, sync: true })
    await a.servers.categories.placeChannel(room, plans, null)
    expect(a.servers.sumOf(room).chcats[plans]).toMatchObject({ cat: null, sync: false })
    expect(overOf(a, room, plans)[bob]?.allow).toBe(P.ViewChannel | P.SendMessages)
    await a.servers.categories.placeChannel(room, plans, team)
    await a.servers.categories.deleteCategory(room, team)
    await pump(clock, () => b.servers.views.view(room)?.categories.length === 0, 'bob sees it gone')
    expect(b.servers.views.view(room)!.channels.find(c => c.id === plans)).toMatchObject({
      cat: null,
      sync: false,
    })
  })

  test('a manager ranked below a subject of the rules copies nothing, writes nothing and asks first', async () => {
    const { clock, a, b, room } = await two()
    const top = await a.servers.roles.createRole(room, { name: 'Top', color: null, bits: 0 })
    const mgr = await a.servers.roles.createRole(room, {
      name: 'Mgr',
      color: null,
      bits: P.ManageChannels,
    })
    await a.servers.roles.moveRole(room, top, 10)
    await a.servers.roles.moveRole(room, mgr, 5)
    await a.servers.roles.assignRole(room, b.node.ik, mgr)
    const team = await a.servers.categories.createCategory(room, 'Team')
    await a.servers.setCategoryOverwrite(room, team, `r:${top}`, P.ViewChannel, 0)
    const side = await a.servers.addChannel(room, 'side')
    await a.servers.categories.placeChannel(room, side, team)
    await pump(
      clock,
      () => b.servers.views.view(room)?.categories.length === 1,
      'bob sees the category'
    )
    await pump(clock, () => b.servers.sumOf(room).chcats[side]?.cat === team, 'bob sees side moved')
    await pump(
      clock,
      () => ((b.servers.views.view(room)?.perms ?? 0) & P.ManageChannels ? true : false),
      'bob manages channels'
    )
    const count = () => Object.keys(b.servers.sumOf(room).channels).length
    const before = count()
    const fails = (p: Promise<unknown>) =>
      p.then(
        () => 'ok',
        (e: Error) => e.message
      )
    expect(await fails(b.servers.addChannelIn(room, 'more', team))).toBe(
      "You can't copy the rules of a role or member ranked above you."
    )
    expect(count()).toBe(before)
    expect(await fails(b.servers.categories.syncChannel(room, side))).toBe(
      "You can't copy the rules of a role or member ranked above you."
    )
    expect(b.servers.sumOf(room).overwrites?.[side] ?? {}).toEqual({})
    expect(b.servers.sumOf(room).chcats[side]).toMatchObject({ sync: false })
  })

  test('separators are made, styled, moved and deleted by managers and show to every member', async () => {
    const { clock, a, b, room } = await two()
    const team = await a.servers.categories.createCategory(room, 'Team')
    await a.servers.categories.editCategory(room, team, { style: 'dots' })
    const plans = await a.servers.addChannelIn(room, 'plans', team)
    const top = await a.servers.categories.createSeparator(
      room,
      '  \u27a4 Updates \u2605  ',
      'dots',
      null
    )
    const inner = await a.servers.categories.createSeparator(room, '', 'line', team)
    const later = await a.servers.addChannelIn(room, 'later', team)
    await pump(
      clock,
      () => {
        const v = b.servers.views.view(room)
        return v?.separators.length === 2 && v.channels.some(c => c.id === later)
      },
      'bob sees both and the last channel'
    )
    const seen = b.servers.views.view(room)!
    expect(seen.categories[0]).toMatchObject({ id: team, style: 'dots' })
    expect(seen.separators.map(p => [p.id, p.label, p.style, p.cat])).toEqual([
      [top, '\u27a4 Updates \u2605', 'dots', null],
      [inner, '', 'line', team],
    ])
    const order = (v: typeof seen) =>
      roomGroups(v, true).categories[0].items.map(i =>
        i.kind === 'channel' ? i.channel.id : `|${i.separator.id}`
      )
    expect(order(seen)).toEqual([plans, `|${inner}`, later])
    await a.servers.categories.editSeparator(room, inner, {
      pos: -1,
      label: 'Head',
      style: 'plain',
    })
    expect(order(a.servers.views.view(room)!)).toEqual([`|${inner}`, plans, later])
    expect(a.servers.sumOf(room).separators[inner]).toMatchObject({ label: 'Head', style: 'plain' })
    await a.servers.categories.editSeparator(room, top, { cat: team })
    expect(order(a.servers.views.view(room)!)).toEqual([`|${inner}`, plans, later, `|${top}`])
    const fails = (p: Promise<unknown>) =>
      p.then(
        () => 'ok',
        (e: Error) => e.message
      )
    expect(
      await fails(a.servers.categories.createSeparator(room, 'x'.repeat(101), 'dots', null))
    ).toBe('A separator label can have at most 100 characters, without line breaks.')
    await a.servers.categories.deleteCategory(room, team)
    expect(a.servers.views.view(room)!.separators.map(p => p.cat)).toEqual([null, null])
    await a.servers.categories.deleteSeparator(room, inner)
    await pump(clock, () => b.servers.views.view(room)?.separators.length === 1, 'bob sees it gone')
  })

  test('a separator in a category whose channels a member cannot see is hidden with it', async () => {
    const { clock, a, b, room } = await two()
    const team = await a.servers.categories.createCategory(room, 'Team')
    await a.servers.addChannelIn(room, 'secret', team, { restrictView: true })
    await a.servers.categories.createSeparator(room, 'Inside', 'dots', team)
    await a.servers.categories.createSeparator(room, 'Outside', 'dots', null)
    await pump(clock, () => b.servers.views.view(room)?.separators.length === 2, 'bob has both')
    const groups = roomGroups(b.servers.views.view(room)!, false)
    expect(groups.categories).toEqual([])
    expect(
      groups.loose
        .filter(i => i.kind === 'separator')
        .map(i => i.kind === 'separator' && i.separator.label)
    ).toEqual(['Outside'])
  })

  test('a room makes at most 50 categories', async () => {
    const { a, room } = await two()
    const sv = a.servers as unknown as { sumOf: (room: string) => { categories: object } }
    const full = Object.fromEntries(
      Array.from({ length: CATEGORIES_MAX }, (_, i) => [`k${i}`, { name: `c${i}`, pos: i }])
    )
    const sum = sv.sumOf(room)
    const real = sv.sumOf.bind(a.servers)
    sv.sumOf = (r: string) => (r === room ? { ...sum, categories: full } : real(r))
    expect(
      await a.servers.categories.createCategory(room, 'one more').then(
        () => 'ok',
        (e: Error) => e.message
      )
    ).toBe(`A server can have at most ${CATEGORIES_MAX} categories.`)
  })

  test('writes keep the fields of newer versions', async () => {
    const { a, room } = await two()
    const team = await a.servers.categories.createCategory(room, 'Team')
    const ch = await a.servers.addChannelIn(room, 'plans', team)
    // A newer app's fields, written as that app would.
    const sv = a.servers as unknown as {
      emit: (room: string, t: string, make: () => Record<string, unknown>) => Promise<string>
    }
    await sv.emit(room, 'category', () => ({ id: team, name: 'Team', pos: 0, style: 'stars' }))
    await sv.emit(room, 'chcat', () => ({ ch, cat: team, sync: true, mark: 1 }))
    await a.servers.categories.editCategory(room, team, { name: 'Crew' })
    await a.servers.categories.placeChannel(room, ch, null)
    expect(a.servers.sumOf(room).categories[team]).toEqual({
      name: 'Crew',
      pos: 0,
      extra: { style: 'stars' },
    })
    await a.servers.categories.editCategory(room, team, { style: 'line' })
    expect(a.servers.sumOf(room).categories[team]).toEqual({ name: 'Crew', pos: 0, style: 'line' })
    await a.servers.categories.editCategory(room, team, { style: 'default' })
    expect(a.servers.sumOf(room).categories[team]).toEqual({ name: 'Crew', pos: 0 })
    expect(a.servers.sumOf(room).chcats[ch]).toEqual({
      cat: null,
      sync: false,
      extra: { mark: 1 },
    })
  })
})

// The server view remains synchronous for existing callers. Only changed member facts go
// to the core, and only rows in its patch get new JS objects. During a cold start it
// supplies those rows in the same 50-member pages as subsequent readers.
import { answer, core } from '../core_load'
import { toStored, type MemberSum, type Summary } from '../acl/summary'
import { memberOf, permsOf } from '../state'
import type { MemberView, ServerView } from './types'
import type { RtView, ViewEnv } from './views'

interface MemberPage {
  rev: number
  next: number | null
  put: MemberView[]
  remove: string[]
  order?: string[]
  joined: number
  online: number
  holders?: Record<string, number>
}

interface Seen {
  member: MemberSum
  names: readonly (string | undefined)[]
  online: boolean
  contact: boolean
  trying: boolean
  locked: boolean
}

type List = Pick<ServerView, 'members' | 'online' | 'joined'> & { holders: Map<string, number> }

type Layout = Pick<ServerView, 'channels' | 'roles' | 'categories' | 'separators'>

interface LayoutKey {
  summary: Summary
  timedOut: boolean
  holders: List['holders']
  display: string
  who: string
}

type Patch = { put: number[]; remove: string[]; reorder: boolean }

// Reuse the JS rows in the previous snapshot, including their bigint channel masks.
class Section<T> {
  private patcher = new (core().ServerSection)()
  private held = new Map<string, T>()
  private list: T[] = []

  update(entries: [string, T][]) {
    const patch = answer<Patch>(
      this.patcher.update(
        JSON.stringify(entries, (_key, v: unknown) => (typeof v === 'bigint' ? String(v) : v))
      )
    )
    if (!patch.reorder && !patch.put.length) return this.list
    for (const id of patch.remove) this.held.delete(id)
    for (const i of patch.put) this.held.set(entries[i][0], entries[i][1])
    this.list = entries.map(([id]) => this.held.get(id)!)
    return this.list
  }
}

class Projection {
  private roster = new (core().ServerRoster)()
  private viewer = ''
  private seen = new Map<string, Seen>()
  private rows = new Map<string, MemberView>()
  private slots = new Map<string, number>()
  private list: List = { members: [], joined: 0, online: 0, holders: new Map() }
  private rev = 0
  private layoutKey?: LayoutKey
  private layoutRows?: Layout
  private channels = new Section<Layout['channels'][number]>()
  private roles = new Section<Layout['roles'][number]>()
  private categories = new Section<Layout['categories'][number]>()
  private separators = new Section<Layout['separators'][number]>()
  private seats = new Section<ServerView['voice'][string]>()
  private voiceList?: ServerView['voice'][string][]
  private voiceRows: ServerView['voice'] = {}

  members(
    s: Summary,
    rt: RtView | null,
    env: ViewEnv,
    online: Set<string>,
    clock: number,
    roles: string[],
    profile: (member: MemberSum) => Partial<MemberView>
  ) {
    const mine = memberOf(s, env.me)
    const viewer = {
      me: env.me,
      owners: s.owners,
      rank: toStored(mine?.rank),
      perms: permsOf(s, env.me),
      rules: s.rules,
      admins: mine?.admin?.adm === true,
      joined: mine?.m === 'join',
      roles,
      reason: env.lim.display.reason,
      label: env.lim.display.label,
      resolving: !!rt && rt.roster === undefined,
      required: rt?.roster?.role,
    }
    const context = JSON.stringify([viewer, s.profiles, env.lim.server.memberNameMax])
    const same = context === this.viewer
    const put: unknown[] = []
    const remove: string[] = []
    const changed = new Map<string, Seen>()
    for (const ik of this.seen.keys()) if (!Object.hasOwn(s.members, ik)) remove.push(ik)
    for (const ik in s.members) {
      const m = s.members[ik]
      const old = this.seen.get(ik)
      const live = online.has(ik)
      const contact = env.contact(ik)
      const trying = m.m === 'invite' && !!m.waits && env.trying(ik)
      const locked = (m.reset?.lock?.until ?? 0) > Math.floor(clock / 1000)
      const names = env.nameSources?.(ik) ?? [env.name(ik), env.profileName?.(ik)]
      if (
        same &&
        old?.member === m &&
        old.online === live &&
        old.contact === contact &&
        old.trying === trying &&
        old.locked === locked &&
        names.length === old.names.length &&
        names.every((v, i) => v === old.names[i])
      )
        continue
      changed.set(ik, { member: m, online: live, contact, trying, locked, names })
      put.push({
        ik,
        m: m.m,
        rank: toStored(m.rank),
        roles: m.roles,
        joinTs: m.joinTs,
        banRank: toStored(m.banRank),
        banUntil: m.banUntil,
        banBy: m.banBy,
        banReason: m.banReason,
        timeoutUntil: m.timeoutUntil,
        timeoutReason: m.timeoutReason,
        inviters: m.inviters,
        waits: m.waits,
        codeId: m.codeId,
        codeLabel: m.codeLabel,
        code: m.code,
        via: m.via,
        admin: m.admin,
        name: env.name(ik),
        profileName: env.profileName?.(ik),
        profile: profile(m),
        contact,
        trying,
        online: live,
      })
    }
    if (!put.length && !remove.length) return this.list
    let page = answer<MemberPage>(this.roster.apply(JSON.stringify({ viewer, put, remove })))
    this.viewer = context
    for (const id of remove) this.seen.delete(id)
    for (const [id, next] of changed) this.seen.set(id, next)
    if (page.rev === this.rev) return this.list
    const members = page.order ? [] : this.list.members.slice()
    const order: string[] = []
    const { joined, online: count, holders, rev } = page
    for (;;) {
      for (const id of page.remove) this.rows.delete(id)
      for (const row of page.put) {
        this.rows.set(row.ik, row)
        if (!page.order) members[this.slots.get(row.ik)!] = row
      }
      if (page.order) order.push(...page.order)
      if (page.next === null) break
      page = answer<MemberPage>(this.roster.page(page.next, false))
    }
    if (page.order) {
      this.slots.clear()
      for (const ik of order) {
        this.slots.set(ik, members.length)
        members.push(this.rows.get(ik)!)
      }
    }
    const counts = Object.entries(holders ?? {})
    const before = this.list.holders
    this.list = {
      members,
      joined,
      online: count,
      holders:
        before.size === counts.length && counts.every(([id, n]) => before.get(id) === n)
          ? before
          : new Map(counts),
    }
    this.rev = rev
    return this.list
  }

  layout(key: LayoutKey, make: () => Layout) {
    const old = this.layoutKey
    if (
      this.layoutRows &&
      old?.summary === key.summary &&
      old.who === key.who &&
      old.timedOut === key.timedOut &&
      old.holders === key.holders &&
      old.display === key.display
    )
      return this.layoutRows
    const next = make()
    const keyed = <T extends { id: string }>(list: T[]): [string, T][] => list.map(r => [r.id, r])
    this.layoutKey = key
    return (this.layoutRows = {
      channels: this.channels.update(keyed(next.channels)),
      roles: this.roles.update(keyed(next.roles)),
      categories: this.categories.update(keyed(next.categories)),
      separators: this.separators.update(keyed(next.separators)),
    })
  }

  voice(current: ServerView['voice']) {
    const entries = Object.entries(current)
    const lists = this.seats.update(entries)
    if (lists !== this.voiceList) {
      this.voiceList = lists
      this.voiceRows = Object.fromEntries(entries.map(([id], i) => [id, lists[i]]))
    }
    return this.voiceRows
  }
}

const projections = new WeakMap<RtView, Projection>()
export function projection(rt: RtView | null) {
  if (!rt) return new Projection()
  let held = projections.get(rt)
  if (!held) projections.set(rt, (held = new Projection()))
  return held
}

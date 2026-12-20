import { dryRun, giveawayDraw, localTime } from '../../automation'
import { isRecord, toHex } from '../../bytes'
import { sha256 } from '../../crypto/hash'
import { END, ENTER, giveawayButtons, LEAVE, REROLL, type Giveaway } from '../../giveaway'
import { canView } from '../acl/rules'
import type { Summary } from '../acl/summary'
import { autoPaused, lockedDoc, type AutoDoc, type Docs, type Held } from '../automation_docs'
import { canonicalBytes } from '../canonical'
import { serverWire, type EventRecord } from '../db'
import { expired } from '../disappear'
import { chanFactsOf, managesAutomationsIn, memberOf, permsOf, timedOut } from '../state'
import { assembled, memberRole, waits } from './admission'
import type { ServerCtx } from './context'
import { content, send } from './messages'
import { believedDoc, mayPost, slotField } from './post_runs'
import { take, type Taken } from './runner'
import { ServerError } from './types'

export function giveawayOf(body: Record<string, unknown>) {
  const k = body.kit
  if (
    !isRecord(k) ||
    k.kit !== 'giveaway' ||
    typeof k.channel !== 'string' ||
    typeof k.prize !== 'string' ||
    typeof k.winners !== 'number' ||
    typeof k.ends_at !== 'number'
  )
    return null
  return {
    channel: k.channel,
    prize: k.prize,
    winners: k.winners,
    endsAt: k.ends_at,
    requirements: Array.isArray(k.requirements) ? k.requirements : [],
  }
}

type Kit = NonNullable<ReturnType<typeof giveawayOf>>
const data = (r: EventRecord): Record<string, unknown> => {
  const c = serverWire(r).c
  return isRecord(c) ? c : {}
}

export const giveawayText = (kit: Kit) =>
  `Giveaway - ${kit.prize}\n\n${kit.winners} ${kit.winners === 1 ? 'winner' : 'winners'} - Ends <t:${kit.endsAt}:F>`

export async function postGiveaway(
  cx: ServerCtx,
  room: string,
  doc: Held<AutoDoc>,
  aid: string,
  kit: Kit
) {
  const s = cx.sumOf(room)
  if (
    doc.doc.body.enabled === false ||
    (autoPaused(s.autoState) && !lockedDoc(doc.doc)) ||
    !managesAutomationsIn(s, cx.me) ||
    !mayPost(s, doc.author, cx.me, 'send_message', kit.channel)
  )
    throw new ServerError('This giveaway cannot be posted here.')
  if (kit.endsAt * 1000 <= cx.clock.now()) throw new ServerError('Choose a future end time.')
  await send(cx, room, {
    ch: kit.channel,
    body: giveawayText(kit),
    components: giveawayButtons,
    auto: { via: doc.doc.id, slot: `${doc.doc.id}:giveaway:${doc.event}:${cx.clock.now()}:${aid}` },
  })
}

const visible = (r: EventRecord, now: number) =>
  r.layer === 'c' && !r.redacted && !r.purged && !r.unreadable && !r.imp && !expired(r, now)

export function giveawayPost(post: EventRecord, doc: Held<AutoDoc>) {
  const kit = giveawayOf(doc.doc.body)
  if (!kit || post.chan !== kit.channel) return null
  const slot = slotField(data(post))
  if (!slot?.startsWith(`${doc.doc.id}:giveaway:${doc.event}:`)) return null
  return kit
}

const entriesOf = async (cx: ServerCtx, post: EventRecord) => {
  // Presses are indexed by room and kind, including on databases created before giveaways.
  const range = IDBKeyRange.bound(
    [post.room, 'press', post.sortKey],
    [post.room, 'press', '\uffff']
  )
  const records = (await cx.db.getAllFromIndex('events', 'room_type_sort', range)).filter(
    r => r.chan === post.chan && visible(r, cx.clock.now()) && data(r).target === post.id
  )
  if (!records.length) return records
  const shown = await cx.host.display(
    post.room,
    records.map(r => r.id)
  )
  return records.filter((_, i) => shown[i] && !shown[i].hidden && !shown[i].guest)
}

// Read requirements as component conditions, with stable random inputs on all readers.
function accepts(
  s: Summary,
  role: string | null,
  kit: Kit,
  post: EventRecord,
  ik: string,
  at: number
) {
  const m = memberOf(s, ik)
  if (m?.m !== 'join' || waits(s, role, ik) || !canView(chanFactsOf(s), ik, kit.channel))
    return false
  if (!kit.requirements.length) return true
  return dryRun({
    id: post.id,
    rules: s.rules,
    ownerBits: permsOf(s, post.sender),
    body: {
      name: 'Giveaway',
      trigger: { type: 'component', panel: ENTER },
      conditions: kit.requirements,
      actions: [{ type: 'notify', aid: 'a', text: 'Entered' }],
    },
    event: {
      kind: 'component',
      component: ENTER,
      channel: kit.channel,
      message: post.id,
      at,
      member: {
        name: ik,
        roles: [...m.roles],
        bits: permsOf(s, ik),
        joined_at: m.joinTs === undefined ? undefined : Math.floor(m.joinTs / 1000),
      },
    },
    draws: [...sha256(canonicalBytes([post.id, ik]))].map(x => x % 100),
    local: localTime('UTC', at),
  }).verdict.fires
}

// Only an authorised manager can shorten the entry window or ask for the next draw.
// Two simultaneous requests for the same round count once. Signed events stay in room order.
export async function giveawayState(
  cx: ServerCtx,
  post: EventRecord,
  kit: Kit,
  docs: Docs
): Promise<Giveaway> {
  const s = cx.sumOf(post.room)
  const role = memberRole(assembled(docs), s)
  const now = cx.clock.now()
  const presses = await entriesOf(cx, post)
  const entries = new Map<string, string>()
  let until = kit.endsAt * 1000
  let round = 0
  for (const p of presses) {
    const b = data(p)
    if (p.effTs > now || p.effTs < post.effTs) continue
    if (b.cid === END || b.cid === REROLL) {
      if (!managesAutomationsIn(s, p.sender) || !canView(chanFactsOf(s), p.sender, kit.channel))
        continue
      if (b.cid === END && p.effTs < until) until = p.effTs
      if (
        b.cid === REROLL &&
        p.effTs >= until &&
        Array.isArray(b.values) &&
        b.values.length === 1 &&
        b.values[0] === String(Math.max(1, round) + 1)
      )
        round = Math.max(1, round) + 1
      continue
    }
    if (p.effTs >= until || b.want !== undefined || b.values !== undefined) continue
    if (b.cid === LEAVE) entries.delete(p.sender)
    if (b.cid === ENTER && !entries.has(p.sender)) entries.set(p.sender, p.id)
  }
  if (now >= until && !round) round = 1
  const names = [...entries.keys()]
    .filter(ik => accepts(s, role, kit, post, ik, Math.floor(Math.min(now, until) / 1000)))
    .sort()
  const signed = names.map(ik => entries.get(ik))
  const past: string[] = []
  let winners: string[] = []
  let seed: string | null = null
  for (let i = 1; i <= round; ++i) {
    seed = toHex(sha256(canonicalBytes(['giveaway', post.id, i, signed])))
    winners = giveawayDraw({ entries: names, n: kit.winners, seed, past })
    past.push(...winners)
  }
  return {
    ends_at: Math.floor(until / 1000),
    count: names.length,
    entered: entries.has(cx.me),
    closed: round > 0,
    round,
    winners,
    seed,
  }
}

export async function pressGiveaway(
  cx: ServerCtx,
  post: EventRecord,
  kit: Kit,
  docs: Docs,
  cid: string
) {
  const s = cx.sumOf(post.room)
  if (!canView(chanFactsOf(s), cx.me, kit.channel) || timedOut(s, cx.me, cx.clock.now()))
    throw new ServerError('You cannot enter this giveaway.')
  const state = await giveawayState(cx, post, kit, docs)
  if (cid === END || cid === REROLL) {
    if (!managesAutomationsIn(s, cx.me) || state.closed !== (cid === REROLL))
      throw new ServerError('This draw is unavailable.')
  } else {
    if (cid !== ENTER && cid !== LEAVE) throw new ServerError('This button is gone.')
    if (state.closed) throw new ServerError('This giveaway has ended.')
    if (
      cid === ENTER &&
      !accepts(
        s,
        memberRole(assembled(docs), s),
        kit,
        post,
        cx.me,
        Math.floor(cx.clock.now() / 1000)
      )
    )
      throw new ServerError('You do not meet the requirements for this giveaway.')
    if (state.entered === (cid === ENTER)) return
  }
  await content(cx, post.room, 'press', {
    target: post.id,
    ch: kit.channel,
    cid,
    ...(cid === REROLL ? { values: [String(state.round + 1)] } : {}),
  })
}

const observed = new WeakMap<ServerCtx, Map<string, { seq: number; next: number }>>()

// The result uses a separate slot per original message and round. A reader computes the
// winners independently. The runner posts once, after checking the slot again on its turn.
export async function giveawaysDue(cx: ServerCtx, room: string, docs: Docs): Promise<Taken[]> {
  const draws = docs.autos.flatMap(doc => {
    const kit = giveawayOf(doc.doc.body)
    return kit ? [{ doc, kit }] : []
  })
  if (!draws.length) return []
  let cache = observed.get(cx)
  if (!cache) observed.set(cx, (cache = new Map()))
  const now = cx.clock.now()
  const seq = cx.rooms.get(room)?.lastSeq ?? 0
  const was = cache.get(room)
  if (was && was.seq === seq && now < was.next) return []
  let next = Infinity
  const turns: Promise<Taken>[] = []
  const s = cx.sumOf(room)
  for (const { doc, kit } of draws) {
    const saved = await cx.db.get('events', doc.event)
    if (!saved) continue
    const range = IDBKeyRange.bound(
      [room, kit.channel, saved.sortKey],
      [room, kit.channel, '\uffff']
    )
    const messages = async () =>
      (await cx.db.getAllFromIndex('events', 'room_chan_sort', range)).filter(
        r => r.type === 'msg' && visible(r, now)
      )
    const rows = await messages()
    for (const post of rows) {
      if (!giveawayPost(post, doc) || believedDoc(s, docs, post)?.event !== doc.event) continue
      const state = await giveawayState(cx, post, kit, docs)
      if (!state.closed) {
        next = Math.min(next, kit.endsAt * 1000)
        continue
      }
      const slot = `${doc.doc.id}:draw:${post.id}:${state.round}`
      const seen = (records: EventRecord[]) =>
        records.some(
          r =>
            slotField(data(r)) === slot && believedDoc(cx.sumOf(room), docs, r)?.event === doc.event
        )
      if (seen(rows)) continue
      const eligible = (sum: Summary, ik: string) =>
        mayPost(sum, doc.author, ik, 'send_message', kit.channel)
      turns.push(
        take(cx, {
          room,
          event: slot,
          authors: [doc.author],
          automation: doc.doc.id,
          locked: lockedDoc(doc.doc),
          pausable: false,
          moderation: false,
          eligible,
          allowed: sum => eligible(sum, cx.me),
          done: async () => seen(await messages()),
          act: async () => {
            const live = await cx.db.get('events', post.id)
            if (!live || !visible(live, cx.clock.now())) return
            const current = await giveawayState(cx, live, kit, docs)
            if (current.round !== state.round) return
            const names = current.winners.map(ik => `@${cx.nameOf(ik, room)}`)
            const body = `Draw ${current.round} - ${names.length ? 'Winners: ' + names.join(', ') : 'No eligible entrants.'}`
            await send(cx, room, { ch: kit.channel, body, auto: { via: doc.doc.id, slot } })
          },
        })
      )
    }
  }
  // A skipped or failed runner can retry even without a new message.
  cache.set(room, { seq, next: turns.length ? Math.min(next, now + 30_000) : next })
  return Promise.all(turns)
}

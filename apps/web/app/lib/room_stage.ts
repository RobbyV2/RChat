// Rooms in stage mode (spec §4.5.2), their SFU capacity (§4.5.5) and the P2P stage records
// (§4.5.10). Pure. Revision 2: the rank rule (review I5), sticky mutes and keep-out (I6), the
// hand cooldown (M14), room-wide audience mutes on a mesh (I4), capacity from the SFU's
// forwarding budget (I2). Revision 3: "until the room empties" waits out the reconnect grace
// (re-review RM6), video beyond the audio reservation is best-effort unless the room reserves it
// (RI4), and the P2P stage is a per-entry merge with tombstones, presence and authority at each
// record's ACL position (RC1, RI1, RM4). Revision 4 (re-review 2): best-effort video takes a capped
// share of the copy's free streams and yields to any audio reservation (R2-I3); P2P entries order by
// a per-entry counter with a kept floor (R2-I1), records dedupe by id and peers reconcile through a
// digest in presence frames (R2-I2), pending records are bounded (R2-M1), a session is anchored to
// its earliest valid record (R2-M2), and liveness reads presence only within ttl (R2-M3).

export type Mode = 'open' | 'stage'
export type Source = 'audio' | 'camera' | 'screen'

export interface Person {
  role: 'speaker' | 'listener'
  hand: number | null // raised at
  invitedBy: string | null
  muted: boolean // by a moderator (mirrors Room.mutes while they are in the room)
  stageApp: boolean // joined with VoiceJoin {stage: true}
  moderator: boolean // a room moderator (§4.3)
  owner: boolean
  perms: number // instance: server-wide permission bits (can_moderate compares these)
  rank: number // P2P: higher is more senior (outranks)
  timedOut: boolean
  bot: boolean
}

export interface Room {
  order: 'instance' | 'p2p' // which rank rule applies between moderators
  transport: 'mesh' | 'sfu'
  mode: Mode
  camera: boolean
  screen: boolean
  hands: boolean
  botsListen: boolean
  autoEndMin: number
  userLimit: number // 0: the instance cap
  caps: { speakers: number; listeners: number; hands: number; room: number }
  capacity: number | null // listeners the SFU copy can carry now (stageCapacity); null on a mesh
  live: boolean
  topic: string | null
  sid: string | null
  spotlight: string[]
  emptySince: number | null
  emptyAt: number | null // when the roster last became empty (RM6)
  reserveVideo: boolean // RI4: reserve every participant at the full cost (lastN + tiles)
  people: Record<string, Person>
  mutes: Record<string, { until: number | null; by: string }> // null: until the room empties
  blocks: Record<string, number> // kept out until
  handCooldown: Record<string, number> // no new raise until
}

// `scope: 'room'` goes to everyone in the room (and into the join snapshot); `self` only to that
// person's sockets.
export type Effect =
  | { t: 'muted'; to: string; reason: 'audience' | 'moderator'; scope: 'self' | 'room' }
  | { t: 'unmuted'; to: string; reason: 'audience' | 'moderator'; scope: 'self' | 'room' }
  | { t: 'invite'; to: string; by: string }
  | { t: 'disconnect'; to: string }

export type MuteSpan = 'hour' | 'empty' | 'day'

export type StageAction =
  | {
      t: 'join'
      who: string
      stageApp: boolean
      moderator: boolean
      rank: number
      perms?: number
      owner?: boolean
      timedOut?: boolean
      bot?: boolean
    }
  | { t: 'leave'; who: string }
  | { t: 'hand'; who: string; up: boolean }
  | { t: 'lower_hand'; by: string; to: string }
  | { t: 'lower_all'; by: string }
  | { t: 'invite'; by: string; to: string }
  | { t: 'accept'; who: string; yes: boolean }
  | { t: 'move_up'; by: string; to: string; confirmed?: boolean }
  | { t: 'step_down'; who: string }
  | { t: 'move_down'; by: string; to: string }
  | { t: 'mute'; by: string; to: string; on: boolean; span?: MuteSpan }
  | { t: 'disconnect'; by: string; to: string; keepOutMin?: number }
  | { t: 'spotlight'; by: string; keys: string[] }
  | { t: 'start'; by: string; topic: string; sid: string }
  | { t: 'topic'; by: string; topic: string }
  | { t: 'end'; by: string; disconnect: boolean }
  | { t: 'mode'; mode: Mode }
  | { t: 'tick'; now: number }

export const HAND_COOLDOWN_SECS = 600
// "Until the room empties" mutes go only after the roster has been empty this long, longer than
// the reconnect grace, so a rolling restart that drops every socket at once doesn't clear them.
export const EMPTY_GRACE_SECS = 300

export const SERR = {
  notRoom: 'Join the room first',
  notStage: 'Stage mode is off in this room',
  modOnly: 'Only moderators can do that',
  rank: "You can't do that to this person",
  full: 'This room is full',
  blocked: "You can't join this room right now",
  bots: "Bots can't listen in this room",
  stageFull: 'The stage is full',
  handsFull: 'Too many raised hands right now',
  handsOff: 'Raising hands is off in this room',
  handCooldown: 'You can raise your hand again in a few minutes',
  topic: 'Topic must be 1 to 120 characters',
  olderApp: "Their app can't show invites",
  confirm: 'Their app may turn their microphone on as soon as they are moved up. Confirm first.',
  notInvited: 'No invite to answer',
  notSpeaker: 'Not on stage',
  spotlight: 'Spotlight takes up to 4 tiles of people on stage',
  noop: 'Nothing to change',
} as const

export type Stepped = { room: Room; effects: Effect[] } | { error: string }

const clone = (r: Room): Room => ({
  ...r,
  spotlight: [...r.spotlight],
  people: Object.fromEntries(Object.entries(r.people).map(([k, p]) => [k, { ...p }])),
  mutes: Object.fromEntries(Object.entries(r.mutes).map(([k, m]) => [k, { ...m }])),
  emptyAt: r.emptyAt,
  blocks: { ...r.blocks },
  handCooldown: { ...r.handCooldown },
})

const speakers = (r: Room) => Object.entries(r.people).filter(([, p]) => p.role === 'speaker')
const listeners = (r: Room) => Object.entries(r.people).filter(([, p]) => p.role === 'listener')
const handsUp = (r: Room) => Object.values(r.people).filter(p => p.hand !== null).length

// The instance's can_moderate (api/access/perms.rs): the target's bits are a strict subset of the
// actor's.
export const canModerate = (actor: number, target: number) =>
  (target & ~actor) === 0 && target !== actor

// Review I5: a room moderator may move down, mute or disconnect anyone who is neither a room
// moderator nor the owner; between moderators the server rank rule decides (instance:
// can_moderate on server bits; P2P: outranks). Yourself always.
export const canAct = (
  order: Room['order'],
  by: Person | undefined,
  to: Person | undefined,
  self: boolean
) => {
  if (self) return true
  if (!by || !to || !by.moderator) return false
  if (to.owner) return false
  if (!to.moderator) return true
  if (by.owner) return true
  return order === 'instance' ? canModerate(by.perms, to.perms) : by.rank > to.rank
}

const tileOwner = (key: string) => key.split(':')[0]

// Review I4: on a mesh every app in the room must hear the audience mute (older receivers then
// drop listeners' media with their existing code); on the SFU the gate covers receivers, so only
// older apps get it, for their own sending.
const audienceMute = (r: Room, who: string, effects: Effect[]) => {
  if (r.transport === 'mesh')
    effects.push({ t: 'muted', to: who, reason: 'audience', scope: 'room' })
  else if (!r.people[who].stageApp)
    effects.push({ t: 'muted', to: who, reason: 'audience', scope: 'self' })
}

const audienceUnmute = (r: Room, who: string, effects: Effect[]) => {
  if (r.transport === 'mesh')
    effects.push({ t: 'unmuted', to: who, reason: 'audience', scope: 'room' })
  else if (!r.people[who].stageApp)
    effects.push({ t: 'unmuted', to: who, reason: 'audience', scope: 'self' })
}

const goUp = (r: Room, who: string, effects: Effect[]) => {
  const p = r.people[who]
  p.role = 'speaker'
  p.hand = null
  p.invitedBy = null
  audienceUnmute(r, who, effects)
}

const goDown = (r: Room, who: string, effects: Effect[]) => {
  const p = r.people[who]
  p.role = 'listener'
  p.invitedBy = null
  r.spotlight = r.spotlight.filter(k => tileOwner(k) !== who)
  if (r.mode === 'stage') audienceMute(r, who, effects)
}

const muteActive = (r: Room, who: string, now: number) => {
  const m = r.mutes[who]
  return m !== undefined && (m.until === null || m.until > now)
}

export const stepStage = (room: Room, a: StageAction, now: number): Stepped => {
  const r = clone(room)
  const effects: Effect[] = []
  const isMod = (u: string) => r.people[u]?.moderator === true
  const inRoom = (u: string) => r.people[u] !== undefined
  const needMod = (by: string) => (!inRoom(by) ? SERR.notRoom : !isMod(by) ? SERR.modOnly : null)
  const needStage = () => (r.mode !== 'stage' ? SERR.notStage : null)
  const act = (by: string, to: string) => canAct(r.order, r.people[by], r.people[to], by === to)
  switch (a.t) {
    case 'join': {
      if (inRoom(a.who)) return { error: SERR.noop }
      if ((r.blocks[a.who] ?? 0) > now) return { error: SERR.blocked }
      if (a.bot && !r.botsListen) return { error: SERR.bots }
      if (r.emptyAt !== null && now - r.emptyAt >= EMPTY_GRACE_SECS)
        for (const [u, m] of Object.entries(r.mutes)) if (m.until === null) delete r.mutes[u]
      const count = Object.keys(r.people).length
      // VOICE_ROOM_MAX holds for everyone in an open room and on any mesh (it is what a mesh
      // carries, and today's voice_join_capped rule).
      if ((r.mode === 'open' || r.transport === 'mesh') && r.caps.room > 0 && count >= r.caps.room)
        return { error: SERR.full }
      // The room's user limit and the stage's listener capacity don't stop moderators (on the
      // SFU they use the reserved streams).
      if (!a.moderator) {
        if (r.mode === 'stage') {
          const limits = [r.caps.listeners, r.userLimit].filter(x => x > 0)
          if (r.capacity !== null) limits.push(r.capacity)
          const cap = limits.length ? Math.min(...limits) : Infinity
          if (listeners(r).filter(([, p]) => !p.moderator).length >= cap)
            return { error: SERR.full }
        } else if (r.userLimit > 0 && count >= r.userLimit) return { error: SERR.full }
      }
      r.emptyAt = null
      r.people[a.who] = {
        role: r.mode === 'open' ? 'speaker' : 'listener',
        hand: null,
        invitedBy: null,
        muted: false,
        stageApp: a.stageApp,
        moderator: a.moderator,
        owner: a.owner === true,
        perms: a.perms ?? 0,
        rank: a.rank,
        timedOut: a.timedOut === true,
        bot: a.bot === true,
      }
      if (r.mode === 'stage') audienceMute(r, a.who, effects)
      if (muteActive(r, a.who, now)) {
        r.people[a.who].muted = true
        effects.push({ t: 'muted', to: a.who, reason: 'moderator', scope: 'room' })
      }
      break
    }
    case 'leave': {
      if (!inRoom(a.who)) return { error: SERR.notRoom }
      delete r.people[a.who]
      r.spotlight = r.spotlight.filter(k => tileOwner(k) !== a.who)
      if (Object.keys(r.people).length === 0) r.emptyAt = now
      break
    }
    case 'hand': {
      const e = needStage() ?? (!inRoom(a.who) ? SERR.notRoom : null)
      if (e) return { error: e }
      const p = r.people[a.who]
      if (p.role !== 'listener') return { error: SERR.noop }
      if (a.up) {
        if (!r.hands) return { error: SERR.handsOff }
        if (p.hand !== null) return { error: SERR.noop }
        if ((r.handCooldown[a.who] ?? 0) > now) return { error: SERR.handCooldown }
        if (handsUp(r) >= r.caps.hands) return { error: SERR.handsFull }
        p.hand = now
      } else {
        if (p.hand === null) return { error: SERR.noop }
        p.hand = null
      }
      break
    }
    case 'lower_hand': {
      const e = needStage() ?? needMod(a.by) ?? (!inRoom(a.to) ? SERR.notRoom : null)
      if (e) return { error: e }
      if (r.people[a.to].hand === null) return { error: SERR.noop }
      r.people[a.to].hand = null
      r.handCooldown[a.to] = now + HAND_COOLDOWN_SECS
      break
    }
    case 'lower_all': {
      const e = needStage() ?? needMod(a.by)
      if (e) return { error: e }
      for (const [u, p] of Object.entries(r.people)) {
        if (p.hand === null) continue
        p.hand = null
        r.handCooldown[u] = now + HAND_COOLDOWN_SECS
      }
      break
    }
    case 'invite': {
      const e = needStage() ?? needMod(a.by) ?? (!inRoom(a.to) ? SERR.notRoom : null)
      if (e) return { error: e }
      if (!act(a.by, a.to)) return { error: SERR.rank }
      const p = r.people[a.to]
      if (p.role === 'speaker') return { error: SERR.noop }
      if (!p.stageApp) return { error: SERR.olderApp }
      p.invitedBy = a.by
      p.hand = null
      effects.push({ t: 'invite', to: a.to, by: a.by })
      break
    }
    case 'accept': {
      const e = needStage() ?? (!inRoom(a.who) ? SERR.notRoom : null)
      if (e) return { error: e }
      const p = r.people[a.who]
      if (p.invitedBy === null) return { error: SERR.notInvited }
      if (!a.yes) {
        p.invitedBy = null
        break
      }
      if (speakers(r).length >= r.caps.speakers) return { error: SERR.stageFull }
      goUp(r, a.who, effects)
      break
    }
    case 'move_up': {
      const e = needStage() ?? needMod(a.by) ?? (!inRoom(a.to) ? SERR.notRoom : null)
      if (e) return { error: e }
      if (!act(a.by, a.to)) return { error: SERR.rank }
      const p = r.people[a.to]
      if (p.role === 'speaker') return { error: SERR.noop }
      if (!p.stageApp && !a.confirmed) return { error: SERR.confirm }
      if (speakers(r).length >= r.caps.speakers) return { error: SERR.stageFull }
      goUp(r, a.to, effects)
      break
    }
    case 'step_down': {
      const e = needStage() ?? (!inRoom(a.who) ? SERR.notRoom : null)
      if (e) return { error: e }
      if (r.people[a.who].role !== 'speaker') return { error: SERR.notSpeaker }
      goDown(r, a.who, effects)
      break
    }
    case 'move_down': {
      const e = needStage() ?? needMod(a.by) ?? (!inRoom(a.to) ? SERR.notRoom : null)
      if (e) return { error: e }
      if (!act(a.by, a.to)) return { error: SERR.rank }
      const p = r.people[a.to]
      if (p.role !== 'speaker') {
        if (p.invitedBy === null) return { error: SERR.notSpeaker }
        p.invitedBy = null
        break
      }
      goDown(r, a.to, effects)
      break
    }
    case 'mute': {
      const e = needMod(a.by) ?? (!inRoom(a.to) ? SERR.notRoom : null)
      if (e) return { error: e }
      if (!act(a.by, a.to)) return { error: SERR.rank }
      const p = r.people[a.to]
      if (a.on) {
        const span = a.span ?? 'empty'
        const until = span === 'hour' ? now + 3600 : span === 'day' ? now + 86_400 : null
        const was = p.muted
        r.mutes[a.to] = { until, by: a.by }
        p.muted = true
        if (!was) effects.push({ t: 'muted', to: a.to, reason: 'moderator', scope: 'room' })
      } else {
        if (!p.muted) return { error: SERR.noop }
        delete r.mutes[a.to]
        p.muted = false
        effects.push({ t: 'unmuted', to: a.to, reason: 'moderator', scope: 'room' })
      }
      break
    }
    case 'disconnect': {
      const e = needMod(a.by) ?? (!inRoom(a.to) ? SERR.notRoom : null)
      if (e) return { error: e }
      if (a.by === a.to || !act(a.by, a.to)) return { error: SERR.rank }
      delete r.people[a.to]
      r.spotlight = r.spotlight.filter(k => tileOwner(k) !== a.to)
      if (a.keepOutMin && a.keepOutMin > 0) r.blocks[a.to] = now + a.keepOutMin * 60
      effects.push({ t: 'disconnect', to: a.to })
      break
    }
    case 'spotlight': {
      const e = needStage() ?? needMod(a.by)
      if (e) return { error: e }
      const keys = [...new Set(a.keys)]
      const ok =
        keys.length <= 4 &&
        keys.every(k => {
          const [u, kind, extra] = k.split(':')
          return (
            r.people[u]?.role === 'speaker' &&
            (kind === undefined || kind === 'screen') &&
            extra === undefined
          )
        })
      if (!ok) return { error: SERR.spotlight }
      r.spotlight = keys
      break
    }
    case 'start': {
      const e = needStage() ?? needMod(a.by)
      if (e) return { error: e }
      const n = Array.from(a.topic.trim()).length
      if (n < 1 || n > 120) return { error: SERR.topic }
      if (r.people[a.by].role !== 'speaker' && speakers(r).length >= r.caps.speakers)
        return { error: SERR.stageFull }
      r.live = true
      r.topic = a.topic.trim()
      r.sid = a.sid
      r.emptySince = null
      if (r.people[a.by].role !== 'speaker') goUp(r, a.by, effects)
      break
    }
    case 'topic': {
      const e = needStage() ?? needMod(a.by)
      if (e) return { error: e }
      const n = Array.from(a.topic.trim()).length
      if (n < 1 || n > 120) return { error: SERR.topic }
      r.topic = a.topic.trim()
      break
    }
    case 'end': {
      const e = needStage() ?? needMod(a.by)
      if (e) return { error: e }
      endStage(r, effects)
      if (a.disconnect) {
        for (const u of Object.keys(r.people)) effects.push({ t: 'disconnect', to: u })
        r.people = {}
        r.emptyAt = now
      }
      break
    }
    case 'mode': {
      if (r.mode === a.mode) return { error: SERR.noop }
      r.mode = a.mode
      if (a.mode === 'stage') {
        // Moderators in the room go on stage (up to the cap, in join order); everyone else listens.
        let up = 0
        for (const [u, p] of Object.entries(r.people)) {
          p.hand = null
          p.invitedBy = null
          if (p.moderator && up < r.caps.speakers) {
            p.role = 'speaker'
            up++
          } else {
            p.role = 'listener'
            audienceMute(r, u, effects)
          }
        }
      } else {
        for (const [u, p] of Object.entries(r.people)) {
          if (p.role === 'listener') audienceUnmute(r, u, effects)
          p.role = 'speaker'
          p.hand = null
          p.invitedBy = null
        }
        r.live = false
        r.topic = null
        r.sid = null
        r.spotlight = []
        r.emptySince = null
      }
      break
    }
    case 'tick': {
      if (r.emptyAt !== null && a.now - r.emptyAt >= EMPTY_GRACE_SECS)
        for (const [u, m] of Object.entries(r.mutes)) if (m.until === null) delete r.mutes[u]
      for (const [u, m] of Object.entries(r.mutes)) {
        if (m.until === null || m.until > a.now) continue
        delete r.mutes[u]
        const p = r.people[u]
        if (p?.muted) {
          p.muted = false
          effects.push({ t: 'unmuted', to: u, reason: 'moderator', scope: 'room' })
        }
      }
      if (r.mode !== 'stage' || !r.live) {
        r.emptySince = null
        break
      }
      if (speakers(r).length > 0) {
        r.emptySince = null
        break
      }
      if (r.emptySince === null) r.emptySince = a.now
      else if (r.autoEndMin > 0 && a.now - r.emptySince >= r.autoEndMin * 60) endStage(r, effects)
      break
    }
  }
  return { room: r, effects }
}

const endStage = (r: Room, effects: Effect[]) => {
  r.live = false
  r.topic = null
  r.spotlight = []
  r.emptySince = null
  for (const [u, p] of Object.entries(r.people)) {
    p.hand = null
    p.invitedBy = null
    if (p.role === 'speaker') {
      p.role = 'listener'
      audienceMute(r, u, effects)
    }
  }
}

// §4.5.3 may_send: the SFU publish gate (a refused publish is accepted and forwarded nowhere,
// review I3) and the mesh signalling check for announced video.
export const maySend = (r: Room, who: string, source: Source): boolean => {
  const p = r.people[who]
  if (!p || p.timedOut) return false
  if (source === 'audio' && p.muted) return false
  if (r.mode === 'stage' && p.role !== 'speaker') return false
  if (source === 'camera') return r.camera
  if (source === 'screen') return r.screen
  return true
}

// What a receiver plays: in a stage, speakers only; nobody muted or timed out.
export const plays = (r: Room, from: string): boolean => {
  const p = r.people[from]
  if (!p || p.muted || p.timedOut) return false
  return r.mode === 'open' || p.role === 'speaker'
}

// ---- SFU capacity (review I2) ----

export interface CapacityIn {
  freeStreams: number // forwarded streams the SFU copy has free now (SFU_MAX_STREAMS minus other calls)
  lastN: number // STAGE_AUDIO_LAST_N: loudest voices forwarded to each participant
  // Video tiles reserved per participant: STAGE_VIDEO_TILES when the room reserves video
  // (`reserve_video`), else 0 (video is best-effort beyond the audio reservation, RI4).
  videoTiles: number
  speakers: number // people on stage now (each also receives lastN and the tiles)
  reserve: number // STAGE_RESERVED_STREAMS kept for moderators and people moving up
  listenersMax: number // STAGE_LISTENERS_MAX (0: none)
  userLimit: number // the room's user_limit (0: none)
}

// Each participant costs lastN audio plus the video tiles in forwarded streams.
export const stageCapacity = (c: CapacityIn): number => {
  const cost = c.lastN + c.videoTiles
  const caps = [c.listenersMax, c.userLimit].filter(x => x > 0)
  if (cost <= 0) return caps.length ? Math.min(...caps) : 0
  const free = c.freeStreams - c.reserve - c.speakers * cost
  const carried = Math.max(0, Math.floor(free / cost))
  return Math.min(carried, ...caps)
}

// Best-effort video (re-review RI4, R2-I3). After every participant's audio, video may use at most
// `share` (STAGE_VIDEO_SHARE, default half) of the streams left free on the copy, so the copy keeps
// headroom for new calls; tiles go out breadth-first (the first tile, usually the spotlight, to
// everyone in priority order: speakers, moderators, then listeners by join order; then the second
// tile; and so on). Nobody is refused and no error frame goes out; those without a tile see "Video
// is paused: the server is at capacity".
export const videoAllocation = (c: {
  freeStreams: number
  reserve: number
  lastN: number
  participants: number
  tiles: number
  share?: number
}) => {
  const free = Math.max(0, c.freeStreams - c.reserve - c.participants * c.lastN)
  let left = Math.floor(free * (c.share ?? 0.5))
  const perTile: number[] = []
  for (let k = 0; k < c.tiles; k++) {
    const give = Math.min(c.participants, left)
    perTile.push(give)
    left -= give
  }
  return {
    perTile,
    paused: c.participants - (perTile[0] ?? 0),
    allTiles: perTile[c.tiles - 1] ?? c.participants,
  }
}

// A copy's forwarded-stream budget across every call on it (R2-I3). Audio reservations (stage
// audio, open rooms, DM calls, reserved video) are firm; best-effort tiles are not: an audio
// reservation counts them as free and pauses the lowest-priority tiles to make room, and the video
// share is recomputed from what is left.
export interface CopyCall {
  id: string
  reserved: number
  video?: { participants: number; tiles: number }
}

export const copyBudget = (
  total: number,
  reserve: number,
  calls: readonly CopyCall[],
  share = 0.5
) => {
  const reserved = calls.reduce((n, c) => n + c.reserved, 0)
  const free = Math.max(0, total - reserve - reserved)
  let videoLeft = Math.floor(free * share)
  const tiles: Record<string, number[]> = {}
  for (const c of calls) {
    if (!c.video) continue
    const perTile: number[] = []
    for (let k = 0; k < c.video.tiles; k++) {
      const give = Math.min(c.video.participants, videoLeft)
      perTile.push(give)
      videoLeft -= give
    }
    tiles[c.id] = perTile
  }
  const videoUsed = Object.values(tiles)
    .flat()
    .reduce((n, x) => n + x, 0)
  return { free, videoUsed, headroom: free - videoUsed, tiles }
}

// Admitting an audio reservation: it fits when the copy's firm reservations leave room for it;
// best-effort tiles never stand in the way (they are paused and recomputed).
export const admitAudio = (
  total: number,
  reserve: number,
  calls: readonly CopyCall[],
  cost: number
) => total - reserve - calls.reduce((n, c) => n + c.reserved, 0) >= cost

// Forwarded bit rate per participant: Opus at the room's bitrate plus about 20 kbit/s of
// RTP/UDP/IP and SRTP overhead per stream (50 packets a second of about 50 bytes of headers),
// plus the video tiles at a simulcast layer's rate.
export const AUDIO_OVERHEAD_KBPS = 20
export const egressKbps = (
  lastN: number,
  bitrateKbps: number,
  videoTiles: number,
  tileKbps: number
) => lastN * (bitrateKbps + AUDIO_OVERHEAD_KBPS) + videoTiles * tileKbps

// ---- P2P stage records (§4.5.10, revisions 3 and 4) ----
//
// The state is a merge of signed records, entry by entry; no record replaces another wholesale
// (re-review RC1). Entries: `speaker:<ik>` (up, accepted invite, down), `topic`, `on`, `spot`
// (session scope), and `mute:<ik>` (mute, unmute), `keepout:<ik>` (keepout, allow) (room scope,
// sid "room", RM4). Revision 4: each record carries a per-entry counter `v` (1 plus the highest v
// its signer held for that entry); per entry the highest (v, at, by, n) wins, so a stale record
// never beats a later correction however the middle of the chain was pruned (R2-I1). Each app keeps
// a per-entry floor (the highest v seen) and refuses records below it after pruning. An `end` is a
// tombstone: its session never comes back. Authority is judged at each record's own ACL position
// (RI1). Records are deduped by id only, never by the signer's counter (R2-I2). Liveness comes from
// every participant's signed presence (RC1 b).

export type RecKind =
  | 'start'
  | 'topic'
  | 'on'
  | 'up'
  | 'invite'
  | 'down'
  | 'spot'
  | 'end'
  | 'mute'
  | 'unmute'
  | 'keepout'
  | 'allow'

export const ROOM_SID = 'room'
const ROOM_KINDS: RecKind[] = ['mute', 'unmute', 'keepout', 'allow']

export interface StageRecord {
  id: string // hash of the signed body
  sid: string // the session, or ROOM_SID for room-scope kinds
  v: number // the per-entry counter (start and end: 0)
  n: number // the signer's counter (a tie-break only; never used to drop a record)
  at: number // the signer's clock, ms (a tie-break only)
  kind: RecKind
  by: string
  to?: string
  topic?: string
  on?: boolean // `start` and `on`: false for a rehearsal
  keys?: string[] // `spot`
  until?: number | null // `mute`, `keepout`: ms; null for a mute = until the room empties
  ap: readonly string[] // the signer's ACL heads when signing (RI1)
  arrival?: number // receiver-local, for the pending bound (R2-M1)
}

export interface Accept {
  sid: string
  inv: string // the invite record's id
  from: string // signed by this identity
}

export interface P2pCtx {
  now: number
  skewMs: number // records dated further ahead wait (LOCAL.stage.skewMs, 5 min like gvoice)
  positionHeld: (ap: readonly string[]) => boolean // else the record waits, as pending events do
  memberNow: (ik: string) => boolean // a current member (a kick, ban or leave voids their records)
  // A room moderator at C(ap), and still one once the effective denies concurrent with that
  // position (denies that didn't see it) that act on the signer's roles are applied.
  moderatorAt: (ik: string, ap: readonly string[]) => boolean
  canActAt: (by: string, to: string, ap: readonly string[]) => boolean // the rank rule of §4.3 at C(ap)
  moderatorNow: (ik: string) => boolean // for liveness only
  deviceLive: (rec: StageRecord) => boolean
  // Identities present for this session (see livePresence; display only).
  presentIn: (sid: string) => readonly string[]
}

export type Validity = 'valid' | 'invalid' | 'pending'

const NEEDS_TARGET: RecKind[] = ['up', 'invite', 'down', 'mute', 'unmute', 'keepout', 'allow']
const AGAINST: RecKind[] = ['down', 'mute', 'keepout']

// R2-M1: the device and membership come first, so a record from a non-member never waits.
export const validRecord = (r: StageRecord, ctx: P2pCtx): Validity => {
  if (!Number.isSafeInteger(r.v) || r.v < 0) return 'invalid'
  if (!ctx.deviceLive(r) || !ctx.memberNow(r.by)) return 'invalid'
  if (NEEDS_TARGET.includes(r.kind) && r.to === undefined) return 'invalid'
  if ((r.sid === ROOM_SID) !== ROOM_KINDS.includes(r.kind)) return 'invalid'
  if (r.at > ctx.now + ctx.skewMs) return 'pending' // held until our clock is within the skew
  if (!ctx.positionHeld(r.ap)) return 'pending'
  if (r.kind === 'down' && r.to === r.by) return 'valid' // stepping down
  if (!ctx.moderatorAt(r.by, r.ap)) return 'invalid'
  if (AGAINST.includes(r.kind) && r.to !== r.by && !ctx.canActAt(r.by, r.to as string, r.ap))
    return 'invalid'
  return 'valid'
}

// R2-M1: pending records are bounded: at most `perSigner` per signer (the newest by arrival) and
// none older than ttl plus skew.
export const PENDING_PER_SIGNER = 16
export const keepPending = (
  pending: readonly StageRecord[],
  now: number,
  ttlMs: number,
  skewMs: number,
  perSigner = PENDING_PER_SIGNER
) => {
  const fresh = pending.filter(r => now - (r.arrival ?? now) <= ttlMs + skewMs)
  const bySigner = new Map<string, StageRecord[]>()
  for (const r of fresh) bySigner.set(r.by, [...(bySigner.get(r.by) ?? []), r])
  return [...bySigner.values()].flatMap(rs =>
    rs.sort((a, b) => (b.arrival ?? 0) - (a.arrival ?? 0)).slice(0, perSigner)
  )
}

const recLater = (a: StageRecord, b: StageRecord) =>
  a.v > b.v ||
  (a.v === b.v &&
    (a.at > b.at ||
      (a.at === b.at &&
        (a.by > b.by || (a.by === b.by && (a.n > b.n || (a.n === b.n && a.id > b.id)))))))

export const entryOf = (r: StageRecord): string | null => {
  switch (r.kind) {
    case 'up':
    case 'invite':
    case 'down':
      return `speaker:${r.to}`
    case 'mute':
    case 'unmute':
      return `mute:${r.to}`
    case 'keepout':
    case 'allow':
      return `keepout:${r.to}`
    case 'topic':
      return 'topic'
    case 'on':
      return 'on'
    case 'spot':
      return 'spot'
    case 'start':
    case 'end':
      return null
  }
}

export type StageStatus = 'live' | 'frozen' | 'lapsed' | 'none'

export interface P2pStage {
  sid: string | null
  status: StageStatus // display only: live (a moderator present), frozen (speakers, no moderator), lapsed
  on: boolean
  topic: string | null
  speakers: string[]
  spotlight: string[]
  muted: string[] // room scope, in force now
  keptOut: string[] // room scope, in force now
}

export type Floors = ReadonlyMap<string, number> // `${sid}|${entry}` -> the highest v seen

const floorKey = (r: StageRecord) => `${r.sid}|${entryOf(r)}`

// The winners an app keeps after pruning, and the floors it keeps with them (R2-I1). Per entry it
// keeps the record that wins and any that tie it on v (they could still win on the stamp); neutral
// winners (down, unmute, allow) stay as long as records of the entry can still circulate (until the
// session ends, until the room empties). Starts, ends and accepted invites are kept too.
export const pruneStage = (
  records: readonly StageRecord[],
  ctx: P2pCtx
): { kept: StageRecord[]; floors: Map<string, number> } => {
  const valid = dedupe(records).filter(r => validRecord(r, ctx) === 'valid')
  const floors = new Map<string, number>()
  const byEntry = new Map<string, StageRecord[]>()
  const kept: StageRecord[] = []
  for (const r of valid) {
    if (entryOf(r) === null) {
      kept.push(r)
      continue
    }
    const k = floorKey(r)
    floors.set(k, Math.max(floors.get(k) ?? 0, r.v))
    byEntry.set(k, [...(byEntry.get(k) ?? []), r])
  }
  for (const [k, rs] of byEntry) {
    const top = floors.get(k) as number
    kept.push(...rs.filter(r => r.v === top))
  }
  return { kept, floors }
}

const dedupe = (records: readonly StageRecord[]) => {
  const seen = new Map<string, StageRecord>()
  for (const r of records) if (!seen.has(r.id)) seen.set(r.id, r) // by id only (R2-I2)
  return [...seen.values()]
}

export const reduceP2p = (
  records: readonly StageRecord[],
  accepts: readonly Accept[],
  ctx: P2pCtx,
  floors?: Floors
): P2pStage => {
  const valid = dedupe(records).filter(
    r =>
      validRecord(r, ctx) === 'valid' &&
      (entryOf(r) === null || r.v >= (floors?.get(floorKey(r)) ?? 0))
  )
  const winner = (cands: StageRecord[]): StageRecord | null => {
    let best: StageRecord | null = null
    for (const c of cands) if (best === null || recLater(c, best)) best = c
    return best
  }

  // Room scope: mutes and keep-outs, whatever the session.
  const roomEntries = new Map<string, StageRecord[]>()
  for (const r of valid) {
    if (r.sid !== ROOM_SID) continue
    const e = entryOf(r) as string
    roomEntries.set(e, [...(roomEntries.get(e) ?? []), r])
  }
  const muted: string[] = []
  const keptOut: string[] = []
  for (const [e, cands] of roomEntries) {
    const w = winner(cands)
    if (!w) continue
    // A mute with no `until` lasts until the room empties: apps drop such records when they see
    // the room empty past the grace, so a held one is in force.
    const until = w.until ?? null
    if (w.kind === 'mute' && (until === null || until > ctx.now)) muted.push(e.slice(5))
    if (w.kind === 'keepout' && until !== null && until > ctx.now) keptOut.push(e.slice(8))
  }

  // Sessions: ended sids never come back. R2-M2: a session is anchored to its earliest valid
  // record (its start while that is valid), so voiding the start (its signer kicked, its device
  // revoked) doesn't end a stage other moderators are running.
  const ended = new Set(valid.filter(r => r.kind === 'end').map(r => r.sid))
  const anchors = new Map<string, StageRecord>()
  for (const r of valid) {
    if (r.sid === ROOM_SID || ended.has(r.sid)) continue
    const cur = anchors.get(r.sid)
    const earlier = (a: StageRecord, b: StageRecord) =>
      (a.kind === 'start') !== (b.kind === 'start')
        ? a.kind === 'start'
        : a.at < b.at || (a.at === b.at && a.id < b.id)
    if (!cur || earlier(r, cur)) anchors.set(r.sid, r)
  }
  let anchor: StageRecord | null = null
  for (const a of anchors.values())
    if (anchor === null || recLater({ ...a, v: 0 }, { ...anchor, v: 0 })) anchor = a
  const base = { muted: muted.sort(), keptOut: keptOut.sort() }
  if (!anchor)
    return {
      sid: null,
      status: 'none',
      on: false,
      topic: null,
      speakers: [],
      spotlight: [],
      ...base,
    }
  const sid = anchor.sid
  const start = anchor.kind === 'start' ? anchor : null
  const accepted = new Set(accepts.filter(x => x.sid === sid).map(x => `${x.inv}|${x.from}`))
  const entries = new Map<string, StageRecord[]>()
  for (const r of valid) {
    if (r.sid !== sid) continue
    if (r.kind === 'invite' && !accepted.has(`${r.id}|${r.to}`)) continue
    const e = entryOf(r)
    if (e) entries.set(e, [...(entries.get(e) ?? []), r])
  }
  const pick = (e: string) => winner(entries.get(e) ?? [])
  const topicRec = pick('topic')
  const onRec = pick('on')
  const topic =
    topicRec && typeof topicRec.topic === 'string'
      ? topicRec.topic
      : typeof start?.topic === 'string'
        ? start.topic
        : null
  const on = onRec ? onRec.on !== false : start ? start.on !== false : true
  const speakers: string[] = []
  for (const [e] of entries) {
    if (!e.startsWith('speaker:')) continue
    const w = pick(e)
    if (w && (w.kind === 'up' || w.kind === 'invite')) speakers.push(e.slice(8))
  }
  speakers.sort()
  const up = new Set(speakers)
  const spotRec = pick('spot')
  const spotlight = [...new Set(spotRec?.keys ?? [])]
    .filter(k => up.has(k.split(':')[0]))
    .slice(0, 4)
  // Liveness by presence (display only: no playing rule reads it).
  const here = new Set(ctx.presentIn(sid))
  const modsHere = [...here].some(ik => ctx.moderatorNow(ik))
  const speakersHere = speakers.some(ik => here.has(ik))
  const status: StageStatus = modsHere ? 'live' : speakersHere ? 'frozen' : 'lapsed'
  return { sid, status, on, topic, speakers, spotlight, ...base }
}

// ---- Anti-entropy (R2-I2) ----

// A short digest of an app's winners (room scope and the current session), carried in gpresent.
// Equal digests mean equal winners; a mismatch on a direct link makes the receiver pull that peer's
// winners (at most once per peer per refresh). FNV-1a 64 here; the implementation uses the first
// 8 bytes of SHA-256 over the same canonical list.
export const winnersDigest = (records: readonly StageRecord[], ctx: P2pCtx): string => {
  const { kept } = pruneStage(records, ctx)
  const list = kept
    .map(r => `${r.sid}|${entryOf(r) ?? r.kind}|${r.v}|${r.id}`)
    .sort()
    .join('\n')
  let h = 0xcbf29ce484222325n
  for (const ch of new TextEncoder().encode(list)) {
    h ^= BigInt(ch)
    h = (h * 0x100000001b3n) & 0xffffffffffffffffn
  }
  return h.toString(16).padStart(16, '0')
}

// One round on a direct link: when the digests differ, each side pulls the other's winners.
export const reconcile = (a: readonly StageRecord[], b: readonly StageRecord[], ctx: P2pCtx) => {
  if (winnersDigest(a, ctx) === winnersDigest(b, ctx))
    return { a: [...a], b: [...b], pulled: false }
  const wa = pruneStage(a, ctx).kept
  const wb = pruneStage(b, ctx).kept
  return { a: dedupe([...a, ...wb]), b: dedupe([...b, ...wa]), pulled: true }
}

// ---- Presence (R2-M3) ----

export interface PresenceFrame {
  ik: string
  sid: string
  n: number // the signer's clock, ms
  arrival: number // receiver-local
  direct: boolean // received from the signer's own session
}

// Who counts as present for a session: someone whose frame raised their high-water and arrived
// within ttlMs; a relayed frame also must be stamped within ttlMs plus liveSkewMs of our clock
// (not the 5-minute relay window), so a newcomer doesn't see a stage as live for minutes after its
// last moderator left. Status is display only; receivers' playing rules never read it.
export const livePresence = (
  frames: readonly PresenceFrame[],
  sid: string,
  now: number,
  ttlMs: number,
  liveSkewMs: number
) => {
  const high = new Map<string, number>()
  const out = new Set<string>()
  for (const f of [...frames].sort((x, y) => x.arrival - y.arrival)) {
    if (f.n <= (high.get(f.ik) ?? -Infinity)) continue
    high.set(f.ik, f.n)
    if (f.sid !== sid || now - f.arrival > ttlMs) {
      out.delete(f.ik)
      continue
    }
    if (!f.direct && now - f.n > ttlMs + liveSkewMs) {
      out.delete(f.ik)
      continue
    }
    out.add(f.ik)
  }
  return [...out].sort()
}

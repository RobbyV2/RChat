import { sha256 } from '../crypto/hash'
import { ask, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { peerStorage } from '../client/keys'
import { defineSetting } from '../settings'
import { time } from '../platform/time'
import { int, jsonOr, lit, obj, record, str } from '../schema'
import type { P2pApp } from './app/runtime'
import { b64u, utf8 } from './canonical'
import type { SignedListing } from './listing'
import { ops } from '../api/gen'

// Keeps this identity's listings on the account's instance: the rooms it may list are put again
// when what they list changes and once a day, and the ones it no longer lists are taken off.

const DAY_MS = 86_400_000
const CHECK_MS = 3_600_000
const SETTLE_MS = 10_000

// What was put, by room: when and a hash of what it listed.
// { v: 1, rooms: { [room]: { at, h } } }.
export const listingsKey = (username: string) => `rchat_p2p_listings:${username}`

const PUTS = obj({
  v: lit(1),
  rooms: record(obj({ at: int(), h: str({ max: 64 }) }), { max: 500 }),
})
type Puts = Record<string, { at: number; h: string }>

export const parsePuts = (raw: string | null): Puts =>
  raw === null ? {} : jsonOr(raw, PUTS, { v: 1 as const, rooms: {} }).rooms

const putsSetting = defineSetting<Puts, [string]>({
  scope: 'account',
  key: listingsKey,
  decode: parsePuts,
  encode: rooms => JSON.stringify({ v: 1, rooms }),
})

const hashOf = (l: SignedListing) =>
  b64u(sha256(utf8(JSON.stringify([l.ik, l.name, l.about, l.by, l.mode, l.peers])))).slice(0, 22)

// Whether a stored listing is put again: what it lists changed, or a day passed.
export const due = (had: { at: number; h: string } | undefined, h: string, now: number) =>
  !had || had.h !== h || now - had.at >= DAY_MS

export const startP2pListings = (account: AccountSession, app: P2pApp) => {
  const username = account.store.getState().me?.username
  if (!username) return () => {}
  const place = peerStorage(account.conn, username, app.localId)
  let stopped = false
  let running: Promise<void> | null = null
  let again = false
  const on = () => {
    const s = account.store.getState()
    return (
      !stopped &&
      app.isCurrent() &&
      s.me?.username === username &&
      !s.guest &&
      s.settings.p2p &&
      s.settings.p2p_listings &&
      s.settings.server_search !== false
    )
  }
  const save = (puts: Puts) => putsSetting.write(place, puts, username)
  const pass = async () => {
    const st = app.useP2p.getState()
    if (!on() || !st.me || st.elsewhere) return
    const puts = putsSetting.read(place, username)
    const now = time().now()
    const ts = Math.floor(now / 1000)
    const views = Object.entries(st.servers)
    const keep = new Set<string>()
    for (const [room, view] of views) {
      if (view.awaitingAcl) {
        keep.add(room)
        continue
      }
      const signed = app.p2pServer.signedListing(room, ts)
      if (signed === undefined) return
      if (signed === null) continue
      keep.add(room)
      const h = hashOf(signed)
      if (!due(puts[room], h, now)) continue
      try {
        await sendTo(account, ask.call(ops.put_listing, { path: { room }, body: signed }))
        if (!on()) return
        puts[room] = { at: now, h }
        save(puts)
      } catch {
        // Tried again at the next check.
      }
    }
    if (!views.length) return
    for (const room of Object.keys(puts)) {
      if (keep.has(room)) continue
      try {
        await sendTo(account, ask.call(ops.delete_listing, { path: { room } }))
        if (!on()) return
        delete puts[room]
        save(puts)
      } catch {
        // Tried again at the next check.
      }
    }
  }
  const check = () => {
    if (running) {
      again = true
      return
    }
    running = (async () => {
      do {
        again = false
        await pass().catch(() => {})
      } while (again && !stopped)
      running = null
    })()
  }
  let settle: (() => void) | null = time().after(SETTLE_MS, () => {
    settle = null
    check()
  })
  const later = () => {
    settle ??= time().after(SETTLE_MS, () => {
      settle = null
      check()
    })
  }
  const offView = app.useP2p.subscribe((now, before) => {
    if (now.servers !== before.servers || now.elsewhere !== before.elsewhere) later()
  })
  const offSettings = account.store.subscribe((now, before) => {
    if (now.settings !== before.settings) later()
  })
  const hourly = time().every(CHECK_MS, check)
  return () => {
    stopped = true
    settle?.()
    hourly()
    offView()
    offSettings()
  }
}

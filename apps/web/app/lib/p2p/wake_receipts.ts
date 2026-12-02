import { statusOf } from '../api_errors'
import { client } from '../client/client'
import type { AccountSession } from '../client/session'
import { bool, int, jsonOr, lit, obj } from '../schema'
import { localKeys, readLocal, writeLocal } from '../settings'

// A user may erase an identity while its node is stopped or its site is offline.
// Keep only the device and opaque server address needed to finish that withdrawal.
const saved = obj({ v: lit(1), until: int(), removing: bool })
const prefix = (origin: string, username: string) =>
  'rchat_peer_wake:' + JSON.stringify([origin, username]) + '/'
const identityKey = (origin: string, username: string, local: string) =>
  prefix(origin, username) + encodeURIComponent(local) + '/'
type Forget = (device: string, target: string) => Promise<void>

export function withWakeLock<T>(
  origin: string,
  username: string,
  local: string,
  fn: () => Promise<T>
) {
  return client.device.withPushLock(identityKey(origin, username, local), fn)
}

export function saveWakeReceipt(
  origin: string,
  username: string,
  local: string,
  device: string,
  target: string,
  until: number
) {
  const key = identityKey(origin, username, local) + device + '/' + target
  writeLocal(key, JSON.stringify({ v: 1, until, removing: false }))
}

function receipts(account: AccountSession, username: string, local?: string) {
  const base = prefix(account.conn.origin, username)
  const now = Math.floor(account.time.now() / 1000)
  return localKeys(
    local === undefined ? base : identityKey(account.conn.origin, username, local)
  ).flatMap(key => {
    const record = jsonOr(readLocal(key), saved, null)
    const [id, device, target, extra] = key.slice(base.length).split('/')
    if (
      !record ||
      record.until <= now ||
      extra !== undefined ||
      !/^[a-zA-Z0-9_-]{8,80}$/.test(device ?? '') ||
      !/^[a-zA-Z0-9_-]{43}$/.test(target ?? '')
    ) {
      writeLocal(key, null)
      return []
    }
    try {
      return [{ ...record, key, local: decodeURIComponent(id), device, target }]
    } catch {
      writeLocal(key, null)
      return []
    }
  })
}

export function markWakeRemoval(account: AccountSession, username: string, local: string) {
  const recorded = new Set<string>()
  for (const r of receipts(account, username, local)) {
    if (r.removing || writeLocal(r.key, JSON.stringify({ v: 1, until: r.until, removing: true })))
      recorded.add(r.device + '/' + r.target)
  }
  return recorded
}

// The caller holds the identity's lock. Re-enrollment and an earlier removal from a
// different tab must reach the site in the order the device chose them.
export async function flushWakeRemoval(
  account: AccountSession,
  username: string,
  local: string,
  forget: Forget
) {
  for (const r of receipts(account, username, local)) {
    if (!r.removing || account.store.getState().me?.username !== username) continue
    try {
      await forget(r.device, r.target)
    } catch (error) {
      if (statusOf(error) !== 404) continue
    }
    writeLocal(r.key, null)
  }
}

export async function retryWakeRemoval(
  account: AccountSession,
  username: string,
  forget: Forget,
  local?: string
) {
  const pending = new Set(
    receipts(account, username, local)
      .filter(r => r.removing)
      .map(r => r.local)
  )
  for (const id of pending) {
    await withWakeLock(account.conn.origin, username, id, () =>
      flushWakeRemoval(account, username, id, forget)
    )
  }
}

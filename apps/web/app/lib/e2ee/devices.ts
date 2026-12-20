// This browser's encryption device as the page shows it. Setting it up, approving a new device
// of the account by its code, revoking, making a new key and the alarms run in the worker that
// owns the device (`mls_client.ts`).
import type { Device, Directory } from '../api/gen'
import { sha256 } from '../crypto/hash'
import { lit, obj, str } from '../schema'
import { hex, unb64u } from './bytes'

// `renewed`: this storage held a device made before the account keys became hybrid, and a new
// device succeeds it.
export type Setup =
  | { kind: 'bound' }
  | { kind: 'registered'; state: 'pending' | 'active'; renewed?: true }
  | { kind: 'first'; renewed?: true }

export interface ApproveQr {
  username: string
  deviceId: string
  // The hash of the device's keys, base64url.
  keys: string
  code: string
}

export type Checked =
  { kind: 'ok'; device: Device } | { kind: 'mismatch' } | { kind: 'not_pending' }

export type Approved = 'approved' | 'mismatch' | 'not_pending'

export interface Alarm {
  kind: 'own_unapproved' | 'own_key_replaced'
  label?: string
  // Unix seconds.
  at: number
  device?: string
}

const APP_CERT = obj({
  v: lit(2),
  app: obj({ id: str({ min: 1 }), name: str({ min: 1 }) }),
})

// Only a version 2 certificate names an application. The device label can change.
export const applicationOf = (d: Device) => {
  const cert = APP_CERT.parse(d.cert)
  return cert.ok ? cert.value.app : null
}

export type Revoked = 'revoked' | 'needs_reauth'

// The account's devices and key as the directory lists them, checked against the key this
// device holds: whether it holds the listed key, and the alarm when the key was replaced.
export interface OwnDevices {
  dir: Directory
  keyAlarm: Alarm | null
  holdsKey: boolean
}

// A name for this browser's device, from its user agent: "Firefox on Linux".
export const deviceLabel = (ua: string) => {
  const browser = /Edg\//.test(ua)
    ? 'Edge'
    : /Firefox\//.test(ua)
      ? 'Firefox'
      : /Chrome\//.test(ua)
        ? 'Chrome'
        : /Safari\//.test(ua)
          ? 'Safari'
          : 'Browser'
  const os = /Android/.test(ua)
    ? 'Android'
    : /iPhone|iPad|iPod/.test(ua)
      ? 'iOS'
      : /Windows/.test(ua)
        ? 'Windows'
        : /Mac OS X|Macintosh/.test(ua)
          ? 'macOS'
          : /Linux/.test(ua)
            ? 'Linux'
            : null
  return os ? `${browser} on ${os}` : browser
}

// What an alarm says; `date` is its time as the reader reads dates.
export const alarmText = (a: Alarm, date: string) =>
  a.kind === 'own_unapproved'
    ? `A device you haven't approved can read your messages: ${a.label ?? 'Unnamed device'}, added ${date}.`
    : `Your encryption key was replaced on ${date} by ${a.label ?? 'another device'}. If this wasn't you, revoke that device and make a new key.`

// The pending devices of this account that a commit put into one of its groups, as alarms.
export const unapprovedAlarms = (
  leaves: readonly { device: string }[],
  own: readonly Device[]
): Alarm[] => {
  const seen = new Set<string>()
  const out: Alarm[] = []
  for (const l of leaves) {
    if (seen.has(l.device)) continue
    seen.add(l.device)
    const dev = own.find(x => x.id === l.device)
    if (!dev || dev.state !== 'pending') continue
    out.push({
      kind: 'own_unapproved',
      at: dev.created_at,
      device: dev.id,
      ...(dev.label ? { label: dev.label } : {}),
    })
  }
  return out
}

// How a device's signature key reads in the device list: the first 16 bytes of its SHA-256, in
// groups of four hex digits.
export const deviceFingerprint = (signaturePub: string) => {
  const raw = unb64u(signaturePub)
  if (!raw) return ''
  return (hex(sha256(raw).subarray(0, 16)).match(/.{4}/g) ?? []).join(' ')
}

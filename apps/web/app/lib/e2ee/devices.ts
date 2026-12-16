// This browser's encryption device: setting it up after sign-in (binding the keys it already has,
// or registering new ones, the account's first device making the account's identity key), and
// approving a new device of the account by its QR.
import { sha256 } from '../crypto/hash'
import type {
  AccountRecord,
  Approval,
  BindChallenge,
  Cert,
  Device,
  DeviceNew,
  DeviceOut,
  Directory,
  E2eeMe,
  IdentityOut,
  IdentityPut,
  ReAuthBody,
  RevokeReq,
  Share,
} from '../api/gen'
import { statusOf } from '../api_errors'
import { b64u, cat, lp, unb64u } from './bytes'
import { bindBytes, certBytes, rotateBytes } from './certs'
import { hex } from './bytes'
import type { DeviceInfo, Mls } from './mls_client'
import { profileKeyText, verifyProfile } from './profile'

// `renewed`: this storage held a device made before the account keys became hybrid, and a new
// device succeeds it.
export type Setup =
  | { kind: 'bound' }
  | { kind: 'registered'; state: 'pending' | 'active'; renewed?: true }
  | { kind: 'first'; renewed?: true }
  | { kind: 'off' }

export interface ApproveQr {
  username: string
  deviceId: string
  // The hash of the device's keys (`keysHash`), base64url.
  keys: string
  code: string
}

export interface DevicesApi {
  me(): Promise<E2eeMe>
  putIdentity(body: IdentityPut): Promise<IdentityOut>
  registerDevice(body: DeviceNew): Promise<DeviceOut>
  bindChallenge(id: string): Promise<BindChallenge>
  bind(id: string, body: { nonce: string; sig: string }): Promise<unknown>
  directory(username: string): Promise<Directory>
  approve(id: string, body: { cert: Cert; secrets: string }): Promise<DeviceOut>
  approval(id: string): Promise<Approval>
  share(id: string): Promise<Share>
  revoke(id: string, body: RevokeReq): Promise<unknown>
  putAccount(body: AccountRecord): Promise<unknown>
  rename(id: string, label: string): Promise<DeviceOut>
}

type DeviceCalls = Pick<
  Mls,
  | 'device'
  | 'newDevice'
  | 'older'
  | 'retire'
  | 'unlock'
  | 'sign'
  | 'keyPackages'
  | 'reset'
  | 'identity'
  | 'newIdentity'
  | 'certifySelf'
  | 'certifyHeld'
  | 'keepIdentity'
  | 'dropIdentity'
  | 'signRevoke'
  | 'ask'
  | 'sealApproval'
  | 'openApproval'
  | 'rotateTo'
  | 'signAccount'
>

export interface DevicesDeps {
  ds: DevicesApi
  mls: DeviceCalls
  limits: { keypackages_per_device: number; keypackage_days: number }
  // Server-comparable milliseconds.
  now(): number
  label: string
}

// Most KeyPackages one request carries.
const UPLOAD_MAX = 32

const secs = (d: DevicesDeps) => Math.floor(d.now() / 1000)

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

// Opens a shared computer's device with the share its session holds.
const unlock = async (d: DevicesDeps, id: string) => {
  const { share } = await d.ds.share(id)
  if (!(await d.mls.unlock(share))) throw new Error('This shared device needs its session to open')
}

// The account key a device makes as it registers: the account's first, or a new one in place
// of a key of an older suite (`from`).
interface FirstKey {
  reauth: () => Promise<ReAuthBody>
  from?: string
}

// Registers this browser's device: a new one, or `local`, one this storage made whose
// registration was cut short. Its keys are made first and the account key (`first`) is set only
// then, so a setup cut short leaves no account key that no device holds.
const register = async (
  d: DevicesDeps,
  username: string,
  shared: boolean,
  first: FirstKey | null,
  local: DeviceInfo | null = null,
  account: { pub: string; seq: number } | null = null
): Promise<Setup> => {
  const now = secs(d)
  const share = shared && !local ? b64u(crypto.getRandomValues(new Uint8Array(32))) : undefined
  const dev = local ?? (await d.mls.newDevice(username, shared, share))
  const days = d.limits.keypackage_days
  const keypackages = await d.mls.keyPackages(
    Math.max(1, Math.min(d.limits.keypackages_per_device, UPLOAD_MAX)),
    false,
    now,
    days
  )
  const [lastResort] = await d.mls.keyPackages(1, true, now, days)
  let cert: Cert | null = null
  if (first) {
    const made = await d.mls.newIdentity(username, now)
    let seq: number | null = null
    try {
      const rotation = first.from === undefined ? {} : { rotation: { old_pub: first.from } }
      const reauth = await first.reauth()
      seq = (await d.ds.putIdentity({ ...made, ...rotation, reauth })).identity_seq
    } catch (e) {
      await d.mls.dropIdentity()
      if (statusOf(e) !== 409) throw e
    }
    if (seq !== null) {
      cert = await d.mls.certifySelf(now, seq)
      await d.mls.keepIdentity(seq)
    }
  } else if (local && account) {
    cert = await d.mls.certifyHeld(now, account.pub, account.seq)
  }
  const out = await d.ds.registerDevice({
    device_id: dev.id,
    signature_pub: dev.signaturePub,
    history_pub: dev.historyPub,
    label: d.label,
    shared,
    share,
    cert,
    keypackages,
    last_resort: lastResort,
  })
  return { kind: 'registered', state: out.device.state === 'active' ? 'active' : 'pending' }
}

// Sets this browser's device up for `username`. Keys kept from an earlier session bind the new
// session to them; otherwise a new device registers. The account's first device makes the
// account's identity key, which needs `reauth`: without it the answer is `first` and nothing is
// made. A shared computer's keys open only with the share its session holds.
export async function setUp(
  d: DevicesDeps,
  o: { username: string; shared: boolean; reauth?: () => Promise<ReAuthBody> }
): Promise<Setup> {
  const local = await d.mls.device()
  const me = await d.ds.me()
  if (local && local.username === o.username && (await d.mls.older())) return succeed(d, o, me)
  if (local && local.username === o.username) {
    if (me.device?.id === local.id) {
      if (local.shared) await unlock(d, local.id)
      return { kind: 'bound' }
    }
    try {
      if (!me.device) {
        const { nonce } = await d.ds.bindChallenge(local.id)
        const sig = b64u(await d.mls.sign(bindBytes(o.username, local.id, nonce)))
        await d.ds.bind(local.id, { nonce, sig })
        if (local.shared) await unlock(d, local.id)
        return { kind: 'bound' }
      }
    } catch (e) {
      if (statusOf(e) !== 404) throw e
    }
    if (!local.shared && !(await listed(d, o.username, local.id))) return resume(d, o, me, local)
    await d.mls.reset()
  } else if (local) {
    await d.mls.reset()
  }
  if (me.device) await d.ds.revoke(me.device.id, {})
  if (!me.account && !o.reauth) return { kind: 'first' }
  return register(d, o.username, o.shared, me.account || !o.reauth ? null : { reauth: o.reauth })
}

// Whether the account's directory lists device `id`, revoked ones included.
const listed = async (d: DevicesDeps, username: string, id: string) =>
  (await d.ds.directory(username)).devices.some(x => x.id === id)

// A device this storage made whose registration was cut short (the server never listed it)
// registers as it is, keeping what the storage holds, and certifies itself with the account key
// it holds when that is the account's. An account key of the older suite moves first, which
// needs `reauth`; the server then supersedes the devices of that key.
const resume = async (
  d: DevicesDeps,
  o: { username: string; shared: boolean; reauth?: () => Promise<ReAuthBody> },
  me: E2eeMe,
  local: DeviceInfo
): Promise<Setup> => {
  const account = me.account
  const current = !!account && profileKeyText(account.identity_pub)
  const older = !!account && !current
  if (!current && !o.reauth) return older ? { kind: 'first', renewed: true } : { kind: 'first' }
  if (me.device && current) await d.ds.revoke(me.device.id, {})
  const first = current || !o.reauth ? null : { reauth: o.reauth, from: account?.identity_pub }
  const held = current ? { pub: account.identity_pub, seq: account.identity_seq } : null
  const out = await register(d, o.username, false, first, local, held)
  return older && out.kind === 'registered' ? { ...out, renewed: true } : out
}

// A device made before the account keys became hybrid registers again in the same storage,
// keeping the epochs it read. Under an account key of the hybrid suite it waits for approval
// like any new device. Under a key of the older suite it makes the account's new key first,
// which needs `reauth` (without it the answer is `first` and nothing changes); the server then
// supersedes every device of the older key.
const succeed = async (
  d: DevicesDeps,
  o: { username: string; shared: boolean; reauth?: () => Promise<ReAuthBody> },
  me: E2eeMe
): Promise<Setup> => {
  const account = me.account
  const current = !!account && profileKeyText(account.identity_pub)
  if (!current && !o.reauth) return { kind: 'first', renewed: true }
  await d.mls.retire()
  const first = current || !o.reauth ? null : { reauth: o.reauth, from: account?.identity_pub }
  const out = await register(d, o.username, o.shared, first)
  return out.kind === 'registered' ? { ...out, renewed: true } : out
}

const KEY = /^[A-Za-z0-9_-]{43}$/
const CODE = /^[A-Za-z0-9_-]{22}$/
const DEVICE_ID = /^[0-9a-f]{32}$/
const USERNAME = /^[!-9;-@[-{}~]+$/

// What a pending device's QR names its keys by, as they are too long for one: SHA-256 over
// `lp("rchat approve keys v1") || lp(signature_pub) || lp(history_pub)`, base64url.
export const keysHash = (signaturePub: string, historyPub: string) => {
  const sig = unb64u(signaturePub)
  const history = unb64u(historyPub)
  if (!sig || !history) return null
  return b64u(sha256(cat(lp('rchat approve keys v1'), lp(sig), lp(history))))
}

// The text of a pending device's QR.
export const approveQr = (q: ApproveQr) =>
  ['rchat-approve', '2', q.username, q.deviceId, q.keys, q.code].join(':')

export const parseApproveQr = (text: string): ApproveQr | null => {
  const parts = text.trim().split(':')
  if (parts.length !== 6) return null
  const [tag, v, username, deviceId, keys, code] = parts
  if (tag !== 'rchat-approve' || v !== '2') return null
  if (!USERNAME.test(username) || !DEVICE_ID.test(deviceId)) return null
  if (!KEY.test(keys) || !CODE.test(code)) return null
  return { username, deviceId, keys, code }
}

export type Checked =
  { kind: 'ok'; device: Device } | { kind: 'mismatch' } | { kind: 'not_pending' }

// What an approved device of `username` scanned: a pending device of its own account whose key
// is the one the directory lists.
export async function checkScan(
  d: Pick<DevicesDeps, 'ds'>,
  username: string,
  q: ApproveQr
): Promise<Checked> {
  if (q.username !== username) return { kind: 'mismatch' }
  const dir = await d.ds.directory(username)
  const device = dir.devices.find(x => x.id === q.deviceId)
  if (!device || device.state !== 'pending') return { kind: 'not_pending' }
  if (keysHash(device.signature_pub, device.history_pub) !== q.keys) return { kind: 'mismatch' }
  return { kind: 'ok', device }
}

// Approves the scanned device: certifies it with the account's identity key and leaves it the
// key, sealed to its history key with its code.
export async function approveByQr(
  d: DevicesDeps,
  username: string,
  q: ApproveQr
): Promise<'approved' | 'mismatch' | 'not_pending'> {
  const checked = await checkScan(d, username, q)
  if (checked.kind !== 'ok') return checked.kind
  const { cert, secrets } = await d.mls.sealApproval(
    {
      deviceId: q.deviceId,
      signaturePub: checked.device.signature_pub,
      historyPub: checked.device.history_pub,
      code: q.code,
    },
    secs(d)
  )
  try {
    await d.ds.approve(q.deviceId, { cert, secrets })
  } catch (e) {
    if (statusOf(e) === 404) return 'not_pending'
    throw e
  }
  return 'approved'
}

// Whether `dev`'s certificate verifies under the identity key `aek` of `username`.
export const certified = (username: string, dev: Device, aek: string) => {
  const sig = unb64u(dev.signature_pub)
  const history = unb64u(dev.history_pub)
  const key = unb64u(aek)
  const s = dev.cert ? unb64u(dev.cert.sig) : null
  if (!dev.cert || !sig || !history || !key || !s) return false
  return verifyProfile(
    key,
    certBytes('d', username, dev.id, sig, history, dev.cert.issued_at, dev.cert.identity_seq),
    s
  )
}

// On the pending device, once approved: takes the bundle the approving device left, checks its
// own certificate under the account's key, and installs the key when the code is its own.
export async function receiveApproval(
  d: DevicesDeps,
  username: string,
  deviceId: string
): Promise<'installed' | 'bad_code'> {
  const { secrets } = await d.ds.approval(deviceId)
  const me = await d.ds.me()
  const account = me.account
  if (!account) return 'bad_code'
  const dir = await d.ds.directory(username)
  const own = dir.devices.find(x => x.id === deviceId)
  if (!own || !certified(username, own, account.identity_pub)) return 'bad_code'
  return d.mls.openApproval(secrets, account.identity_pub, account.identity_seq)
}

export interface Alarm {
  kind: 'own_unapproved' | 'own_key_replaced'
  label?: string
  // Unix seconds.
  at: number
  device?: string
}

const verifies = (sig: string | null, msg: Uint8Array, key: string) => {
  const s = sig ? unb64u(sig) : null
  const k = unb64u(key)
  return !!s && !!k && verifyProfile(k, msg, s)
}

// Whether the account's key as the directory lists it is the one this device holds (`held`),
// or follows from it through rotations each signed by the key before it and made by one of the
// account's approved devices. Anything else, or a sequence below the highest this device saw,
// is the alarm that the key was replaced.
export const ownKeyAlarm = (
  username: string,
  held: { pub: string; seq: number } | null,
  highest: number,
  dir: Directory
): Alarm | null => {
  if (!held || !dir.identity_pub || dir.identity_seq === null) return null
  const newest = [...dir.rotations].sort((a, b) => b.seq - a.seq)[0]
  const alarm = (): Alarm => {
    const by = dir.devices.find(x => x.id === newest?.device_id)
    return {
      kind: 'own_key_replaced',
      at: newest?.at ?? 0,
      ...(by?.label ? { label: by.label } : {}),
      ...(newest?.device_id ? { device: newest.device_id } : {}),
    }
  }
  if (dir.identity_seq < Math.max(highest, held.seq)) return alarm()
  if (dir.identity_pub === held.pub && dir.identity_seq === held.seq) return null
  let key = held.pub
  for (let seq = held.seq + 1; seq <= dir.identity_seq; seq++) {
    const r = dir.rotations.find(x => x.seq === seq)
    const oldKey = unb64u(key)
    const newKey = r ? unb64u(r.new_pub) : null
    if (!r || r.old_pub !== key || !oldKey || !newKey) return alarm()
    if (!verifies(r.sig, rotateBytes(username, oldKey, newKey, seq), key)) return alarm()
    const by = dir.devices.find(x => x.id === r.device_id)
    if (!by || by.cert === null || by.approved_at === null) return alarm()
    key = r.new_pub
  }
  return key === dir.identity_pub ? null : alarm()
}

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

// What an alarm says; `date` is its time as the reader reads dates.
export const alarmText = (a: Alarm, date: string) =>
  a.kind === 'own_unapproved'
    ? `A device you haven't approved can read your messages: ${a.label ?? 'Unnamed device'}, added ${date}.`
    : `Your encryption key was replaced on ${date} by ${a.label ?? 'another device'}. If this wasn't you, revoke that device and make a new key.`

// How a device's signature key reads in the device list: the first 16 bytes of its SHA-256, in
// groups of four hex digits.
export const deviceFingerprint = (signaturePub: string) => {
  const raw = unb64u(signaturePub)
  if (!raw) return ''
  return (hex(sha256(raw).subarray(0, 16)).match(/.{4}/g) ?? []).join(' ')
}

export type Revoked = 'revoked' | 'needs_reauth'

// Revokes another device of the account: with a record signed by the account's key when this
// device holds it, else with `reauth`; without either nothing is sent.
export async function revokeOther(
  d: DevicesDeps,
  id: string,
  reason: 'lost' | 'retired',
  reauth?: ReAuthBody
): Promise<Revoked> {
  if (reauth) {
    await d.ds.revoke(id, { reason, reauth })
    return 'revoked'
  }
  if (!(await d.mls.identity())) return 'needs_reauth'
  const record = await d.mls.signRevoke(id, secs(d))
  await d.ds.revoke(id, { reason, record })
  return 'revoked'
}

// Replaces the account's key with a new one made here. The approved devices that remain are
// certified again under it; pending and revoked ones are left out. The old key signs the
// handover when this device holds it.
export async function makeNewKey(
  d: DevicesDeps,
  username: string,
  reauth: ReAuthBody
): Promise<number> {
  const dir = await d.ds.directory(username)
  if (!dir.identity_pub || dir.identity_seq === null) throw new Error('This account has no key')
  const now = secs(d)
  const approvedOnly = dir.account?.approved_only ?? false
  const made = await d.mls.newIdentity(username, now, approvedOnly)
  try {
    const listed = dir.identity_pub
    const keep = dir.devices.filter(
      x => x.kind === 'device' && x.state === 'active' && certified(username, x, listed)
    )
    const { rotation, certs } = await d.mls.rotateTo(
      username,
      dir.identity_pub,
      dir.identity_seq + 1,
      now,
      keep.map(x => ({ id: x.id, signaturePub: x.signature_pub, historyPub: x.history_pub }))
    )
    const out = await d.ds.putIdentity({ ...made, rotation, certs, reauth })
    await d.mls.keepIdentity(out.identity_seq)
    return out.identity_seq
  } catch (e) {
    await d.mls.dropIdentity()
    throw e
  }
}

// Signs and stores the account record saying whether only approved devices may read.
export async function setApprovedOnly(d: DevicesDeps, on: boolean) {
  await d.ds.putAccount(await d.mls.signAccount(on, secs(d)))
}

// Whether "Rotate keys now" is offered for a group of `leaves` devices: always in small groups,
// in larger ones only while the instance allows key updates there.
export const rotateNowShown = (
  leaves: number,
  limits: { small_group_leaves: number; rotations_per_day: number }
) => leaves <= limits.small_group_leaves || limits.rotations_per_day > 0

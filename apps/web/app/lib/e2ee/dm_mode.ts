// Whether the next message of a hosted DM is encrypted. The choice is this account's own and
// stays on this device: it never follows from what the server shows. A send that should be
// encrypted and can't be is held, and sending it plain is asked each time.
import { bool, jsonObject, jsonOr } from '../schema'
import { defineSetting } from '../settings'

export interface DmLocal {
  // The lock's state for the next message.
  encrypt: boolean
  // This account sent or read an encrypted message here.
  ever: boolean
}

export interface DmModes {
  // Encrypt new messages in a DM without a choice of its own.
  def: boolean
  // "Don't show again" on what encryption means, before a DM's first encrypted message.
  told: boolean
  dms: Record<string, DmLocal>
  // The ids of this account's own encrypted sends, newest last, per DM.
  own: Record<string, number[]>
}

export const DM_MODES: DmModes = { def: true, told: false, dms: {}, own: {} }

export const OWN_SENDS_MAX = 1000
const DMS_MAX = 2000

export type HoldReason =
  | 'switch_off'
  | 'no_devices'
  | 'devices_missing'
  | 'not_ready'
  | 'paused'
  | 'key_changed'
  | 'new_device'
  | 'blocked'
  | 'unverified'
  | 'no_keypackage'
  | 'file'
  | 'elsewhere'

// What the DM shows this device now.
export interface DmView {
  switchOn: boolean
  // The peer's devices were read from the directory.
  known: boolean
  peerHasDevice: boolean
  // The trust store holds a key for the peer.
  trustedAek: boolean
  paused: boolean
  // The peer's verified key changed and this DM hasn't confirmed sending since.
  keyChanged: boolean
  // An unapproved device of the peer this account hasn't acknowledged.
  unackedDevice?: string
  // A device this account blocked is in the conversation.
  blocked: boolean
  // "Send only to verified devices" is on and someone here isn't verified.
  unverified: boolean
  // A file that can't be sealed (one sent from this device over P2P) waits to go with the
  // message.
  file: boolean
  // This browser holds an approved encryption device.
  ready: boolean
  // Encryption runs in another tab of this browser.
  elsewhere: boolean
}

export const localOf = (m: DmModes, dm: number): DmLocal =>
  m.dms[dm] ?? { encrypt: m.def, ever: false }

// The lock: on or off, and why it can't be used.
export const toggle = (
  local: DmLocal,
  v: Pick<DmView, 'switchOn' | 'peerHasDevice'>,
  peer: string
): { on: boolean; disabled: string | null } => {
  const disabled = !v.switchOn
    ? 'Encryption is turned off'
    : !v.peerHasDevice
      ? `${peer} hasn't set up encryption`
      : null
  return { on: disabled === null && local.encrypt, disabled }
}

const holdOf = (v: DmView): HoldReason | null =>
  !v.switchOn
    ? 'switch_off'
    : !v.ready
      ? 'not_ready'
      : v.elsewhere
        ? 'elsewhere'
        : !v.peerHasDevice
          ? v.trustedAek
            ? 'devices_missing'
            : 'no_devices'
          : v.file
            ? 'file'
            : v.paused
              ? 'paused'
              : v.keyChanged
                ? 'key_changed'
                : v.blocked
                  ? 'blocked'
                  : v.unackedDevice !== undefined
                    ? 'new_device'
                    : v.unverified
                      ? 'unverified'
                      : null

// How a message goes. `want` is the lock as the sender left it. With the lock unusable, what
// this account chose in this DM before decides (`stored`; none before a choice or a send), so a
// lock that can't be used never sends plain unasked.
export const decide = (
  stored: DmLocal | undefined,
  want: boolean,
  v: DmView
): { send: 'encrypted' } | { send: 'plain' } | { hold: HoldReason; quiet: boolean } => {
  if (v.switchOn && v.ready && !v.known && want) return { hold: 'not_ready', quiet: false }
  const usable = v.switchOn && (v.peerHasDevice || v.trustedAek)
  const wanted = usable ? want : !!stored && (stored.encrypt || stored.ever)
  if (!wanted) return { send: 'plain' }
  const hold = holdOf(v)
  return hold ? { hold, quiet: false } : { send: 'encrypted' }
}

// Why a send is held, around the peer's name where it has one: `named` puts the name first.
export const holdParts = (r: HoldReason): { named: boolean; text: string } => {
  switch (r) {
    case 'switch_off':
      return { named: false, text: 'encryption is turned off' }
    case 'no_devices':
      return { named: true, text: " hasn't set up encryption" }
    case 'devices_missing':
      return { named: true, text: "'s encryption devices are missing" }
    case 'not_ready':
      return { named: false, text: 'encryption isn’t ready yet' }
    case 'paused':
      return { named: false, text: 'messages here are paused' }
    case 'key_changed':
      return { named: true, text: "'s encryption key changed" }
    case 'new_device':
      return { named: true, text: ' has a new unapproved device' }
    case 'blocked':
      return { named: false, text: 'a device you blocked is here' }
    case 'unverified':
      return { named: false, text: 'someone here isn’t verified' }
    case 'no_keypackage':
      return { named: true, text: " hasn't been online for a while" }
    case 'file':
      return { named: false, text: 'P2P files aren’t encrypted yet' }
    case 'elsewhere':
      return { named: false, text: 'encryption runs in another tab' }
  }
}

export const holdText = (r: HoldReason, peer: string) => {
  const p = holdParts(r)
  return p.named ? peer + p.text : p.text
}

// An own message that went out encrypted and came back plain.
export const ownSendCheck = (own: readonly number[], m: { id: number; e2ee?: unknown }) =>
  !m.e2ee && own.includes(m.id) ? 'downgrade' : 'ok'

export const withOwnSend = (m: DmModes, dm: number, id: number): DmModes => ({
  ...m,
  own: { ...m.own, [dm]: [...(m.own[dm] ?? []), id].slice(-OWN_SENDS_MAX) },
})

export const withLocal = (m: DmModes, dm: number, next: Partial<DmLocal>): DmModes => {
  const dms: Record<string, DmLocal> = { ...m.dms, [dm]: { ...localOf(m, dm), ...next } }
  const keys = Object.keys(dms)
  for (const k of keys.slice(0, Math.max(0, keys.length - DMS_MAX))) delete dms[k]
  return { ...m, dms }
}

export const dmModesKey = (username: string) => `rchat_e2ee_dm:${username}`

export function parseDmModes(raw: string | null): DmModes {
  let data: Record<string, unknown> | null
  try {
    data = jsonOr(raw, jsonObject, null)
  } catch {
    return DM_MODES
  }
  if (!data || data.v !== 1) return DM_MODES
  const def = bool.parse(data.def)
  const told = bool.parse(data.told)
  const dms: Record<string, DmLocal> = {}
  const own: Record<string, number[]> = {}
  const rows = jsonObject.parse(data.dms)
  if (rows.ok)
    for (const [k, v] of Object.entries(rows.value)) {
      const r = jsonObject.parse(v)
      if (!/^\d+$/.test(k) || !r.ok) continue
      const encrypt = bool.parse(r.value.encrypt)
      const ever = bool.parse(r.value.ever)
      if (encrypt.ok && ever.ok) dms[k] = { encrypt: encrypt.value, ever: ever.value }
    }
  const sends = jsonObject.parse(data.own)
  if (sends.ok)
    for (const [k, v] of Object.entries(sends.value)) {
      if (!/^\d+$/.test(k) || !Array.isArray(v)) continue
      own[k] = v.filter((x): x is number => Number.isSafeInteger(x)).slice(-OWN_SENDS_MAX)
    }
  return {
    def: def.ok ? def.value : DM_MODES.def,
    told: told.ok ? told.value : DM_MODES.told,
    dms,
    own,
  }
}

export const dmModesValue = (m: DmModes) => JSON.stringify({ v: 1, ...m })

export const dmModesSetting = defineSetting<DmModes, [string]>({
  scope: 'account',
  key: dmModesKey,
  decode: parseDmModes,
  encode: dmModesValue,
})

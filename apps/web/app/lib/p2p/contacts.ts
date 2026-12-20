import type { NameLabel } from '../names'
import type { PicWire } from './pictures'
import type { ReplyPreference } from '../reply_preference'
import type { Card } from './card'
import { answer, core } from './core_load'
import { jsonText } from './canonical'
import { liveCerts, type Cert, type Profile, type Revocation, type Succession } from './keys'
import { LOCAL, type Local } from './limits'

// The contact roster (XMPP subscription model): adding someone's card makes them `outgoing`
// until they accept; an unknown identity that reaches us lands in Message requests as
// `incoming`; accepting makes both sides `mutual`. Pure functions over contact records; the node
// persists them.

export type ContactState = 'outgoing' | 'incoming' | 'mutual' | 'blocked'

export interface Contact {
  ik: string
  // The name they claim (card or signed profile); a petname always wins in the UI.
  name: string
  petname: string | null
  profile: Profile | null
  certs: Cert[]
  revocations: Revocation[]
  state: ContactState
  // Ignored requests stay hidden and don't come back.
  ignored: boolean
  intros: string[]
  verified: boolean
  verifiedAt: number | null
  // The identity this one may be impersonating or replacing: shown red until verified.
  warning: string | null
  // A one-line notice: they moved to a new device, or reset their identity.
  notice: { kind: 'moved' | 'reset'; at: number } | null
  host: string
  added: number
  lastSeen: number | null
  // Their profile picture as they last sent it (pictures.ts); read with `parsePic`.
  pic?: PicWire | null
  // How they ask to be answered, as they last sent it; read with `replyPreference`.
  rpref?: ReplyPreference | null
}

// limits.ts `contacts`: the intro a request may carry and how many are kept, the petname, and the
// certs kept per contact (twice as many revocations).
export type ContactLimits = Local['contacts']

export const displayName = (c: Pick<Contact, 'petname' | 'name'>) =>
  c.petname || c.name || 'Unknown'

// Only the names in the roster are needed for a look-alike check.
const nameFields = ({ ik, name, petname, state, ignored }: Contact) => ({
  ik,
  name,
  petname,
  state,
  ignored,
})
export const fold = (s: string) => core().foldName(s)

export const findLookalike = (contacts: Contact[], c: Contact, before?: Contact): string | null =>
  core().contactLookalike(
    JSON.stringify(contacts.map(nameFields)),
    JSON.stringify(nameFields(c)),
    before && JSON.stringify(nameFields(before))
  ) ?? null

// An identity warning stays until the user verifies the contact.
export const recheckName = (contacts: Contact[], before: Contact | undefined, c: Contact) => {
  if (c.warning !== null) return c
  const hit = findLookalike(contacts, c, before)
  return hit === null ? c : { ...c, warning: hit }
}

// Certs of revoked devices are never kept or merged back.
export const mergeCerts = (
  have: Cert[],
  add: Cert[],
  ik: string,
  revs: Revocation[] = [],
  lim: ContactLimits = LOCAL.contacts
) => {
  return answer<Cert[]>(
    core().mergeCerts(JSON.stringify(have), jsonText(add), ik, JSON.stringify(revs), lim.certsKept)
  )
}

export const mergeRevocations = (
  have: Revocation[],
  add: Revocation[],
  ik: string,
  lim: ContactLimits = LOCAL.contacts
) => {
  return answer<Revocation[]>(
    core().mergeRevocations(JSON.stringify(have), jsonText(add), ik, lim.certsKept)
  )
}

export const blank = (ik: string, now: number, host = ''): Contact =>
  answer(core().blankContact(ik, now, host))

const change = (c: Contact, action: object): Contact => {
  const next = core().changeContact(JSON.stringify(c), jsonText(action))
  return next === undefined ? c : answer<Contact>(next)
}

export type AddResult =
  { ok: true; contact: Contact; created: boolean } | { ok: false; error: string }

export const SELF_CARD = "That's your own contact code"
export const BLOCKED = 'You blocked this contact. Remove the block first.'

// Adding a card: a new contact is `outgoing`; one that asked us first becomes `mutual`.
export const addFromCard = (
  contacts: Contact[],
  card: Card,
  me: string,
  now: number,
  lim: ContactLimits = LOCAL.contacts
): AddResult => {
  if (card.ik === me) return { ok: false, error: SELF_CARD }
  const have = contacts.find(c => c.ik === card.ik)
  if (have?.state === 'blocked') return { ok: false, error: BLOCKED }
  const base = have ?? blank(card.ik, now, card.sig_host)
  const next = change(base, {
    op: 'card',
    name: card.name,
    host: card.sig_host,
    certs: card.certs,
    max: lim.certsKept,
  })
  return { ok: true, contact: recheckName(contacts, have, next), created: !have }
}

export type RequestResult =
  | { kind: 'new'; contact: Contact }
  | { kind: 'updated'; contact: Contact }
  | { kind: 'mutual'; contact: Contact }
  | { kind: 'dropped'; why: 'blocked' | 'ignored' | 'limit' }

export const cleanIntro = (raw: unknown, lim: ContactLimits = LOCAL.contacts) =>
  typeof raw === 'string' ? core().cleanIntro(raw, lim.introMax) : ''

export interface Hello {
  ik: string
  certs: Cert[]
  profile: Profile | null
  intro: string
}

// Someone asked to be our contact. Unknown identities become a request with their intro (at most
// `introsMax` distinct intros are kept); one we added ourselves becomes mutual.
export const receiveRequest = (
  contacts: Contact[],
  h: Hello,
  now: number,
  lim: ContactLimits = LOCAL.contacts
): RequestResult => {
  const have = contacts.find(c => c.ik === h.ik)
  const result = answer<RequestResult>(
    core().contactRequest(
      have && JSON.stringify(have),
      jsonText(h),
      now,
      JSON.stringify({
        introMax: lim.introMax,
        introsMax: lim.introsMax,
        petnameMax: lim.petnameMax,
        certsKept: lim.certsKept,
      })
    )
  )
  if (result.kind === 'new') result.contact.warning = findLookalike(contacts, result.contact)
  return result
}

// A newer valid signed profile replaces the claimed name.
export const withProfile = (c: Contact, profile: Profile | null): Contact =>
  profile ? change(c, { op: 'profile', profile }) : c
export const accept = (c: Contact): Contact => change(c, { op: 'accept' })
export const ignore = (c: Contact): Contact => change(c, { op: 'ignore' })
export const block = (c: Contact): Contact => change(c, { op: 'block' })
export const unfriended = (c: Contact): Contact => change(c, { op: 'unfriended' })
export const rename = (c: Contact, petname: string, lim: ContactLimits = LOCAL.contacts): Contact =>
  change(c, { op: 'rename', petname, max: lim.petnameMax })
export const markVerified = (c: Contact, now: number): Contact => change(c, { op: 'verified', now })

// Shield colors: red while a warning stands, green once verified, grey otherwise.
export type Shield = 'warning' | 'verified' | 'unverified'

export const shieldOf = (c: Pick<Contact, 'warning' | 'verified'>): Shield =>
  c.warning !== null ? 'warning' : c.verified ? 'verified' : 'unverified'

export const warningText = (name: NameLabel) =>
  `This contact uses a new key. It may be ${name} after a reset, or someone else.`

export const isRevoked = (c: Pick<Contact, 'revocations'>, dk: string) =>
  c.revocations.some(r => r.dk === dk)

// Pending requests past `max`: the oldest unverified ones, which make room for newer ones.
export const overflowRequests = (all: Contact[], max: number) => {
  const rows = all.map(({ ik, state, ignored, verified, added }) => ({
    ik,
    state,
    ignored,
    verified,
    added,
  }))
  return answer<string[]>(core().overflowRequests(JSON.stringify(rows), max))
}

// Whether we may write to `c` in our conversation: not blocked, not ignored, and not a request
// we have not answered. A peer we hold no record of may be written to.
export const writable = (c: Contact | undefined) =>
  !c || !(c.state === 'blocked' || c.state === 'incoming' || c.ignored)

// Devices we may dial: certified and not revoked.
export const dialable = (c: Contact) =>
  c.state === 'blocked' || c.state === 'incoming' || c.ignored
    ? []
    : liveCerts(c.certs, c.revocations)

// New certs and revocations from the contact. A new device of the same identity is a move,
// not a key change: verification is kept and a notice is shown.
export const updateDevices = (
  c: Contact,
  certs: Cert[],
  revocations: Revocation[],
  now: number,
  lim: ContactLimits = LOCAL.contacts
): Contact => {
  return change(c, { op: 'devices', certs, revs: revocations, now, max: lim.certsKept })
}

// An identity reset signed by both keys moves the contact to the new identity. Verification
// drops, since the key changed.
export const applySuccession = (
  contacts: Contact[],
  s: Succession,
  certs: Cert[],
  profile: Profile | null,
  now: number,
  lim: ContactLimits = LOCAL.contacts
): Contact | null => {
  const old = contacts.find(c => c.ik === s.old)
  if (!old || old.state === 'blocked' || contacts.some(c => c.ik === s.new && !c.ignored))
    return null
  return change(old, { op: 'reset', next: s.new, certs, profile, now, max: lim.certsKept })
}

// The same contact from another copy of this identity (a device import): devices and profile
// merge, a block or a mutual subscription on either side wins, local names and marks stay.
export const mergeContact = (
  local: Contact,
  other: Contact,
  now: number,
  lim: ContactLimits = LOCAL.contacts
): Contact => {
  return change(local, { op: 'merge', other, now, max: lim.certsKept })
}

export const visibleContacts = (all: Contact[]) =>
  all
    .filter(c => c.state !== 'incoming' && c.state !== 'blocked' && !c.ignored)
    .sort((a, b) => displayName(a).localeCompare(displayName(b)))

export const requests = (all: Contact[]) =>
  all.filter(c => c.state === 'incoming' && !c.ignored).sort((a, b) => b.added - a.added)

export const blocked = (all: Contact[]) => all.filter(c => c.state === 'blocked')

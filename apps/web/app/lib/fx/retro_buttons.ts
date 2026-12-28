// Web buttons: 88x31 retro badges on profile cards and server about panels, derived on the
// device from data the viewer is already shown. Nothing is stored or sent. Named "web buttons"
// in copy and `RetroButton` in code: "badge" is the P2P account badge and app-icon badges, and
// "button" alone is every ordinary button.
//
// Rules:
// - Only celebratory and historical facts. Never security or identity facts (encryption, P2P,
//   verification, account confirmation, roles, staff, the site admin): those keep their own
//   indicators, and a button never sits in their row.
// - Only fixed words and numbers, so a button never carries user text (nothing to mask or
//   reveal), and the site-admin flag is never an input.
// - Drawn as DOM text (Silkscreen through CSS), not images, at least 88x31 and growing with
//   the text under text-only zoom.

export const RETRO_MIN_W = 88
export const RETRO_MIN_H = 31

// The 16 VGA colors, by index.
export const VGA = [
  '#000000',
  '#800000',
  '#008000',
  '#808000',
  '#000080',
  '#800080',
  '#008080',
  '#c0c0c0',
  '#808080',
  '#ff0000',
  '#00ff00',
  '#ffff00',
  '#0000ff',
  '#ff00ff',
  '#00ffff',
  '#ffffff',
] as const

export type ButtonStyle = 'bevel' | 'flat' | 'split'

export interface RetroButton {
  id: string
  line1: string
  line2: string | null
  // Dates have room for an abbreviated month on the face, but can be read in full.
  label?: string
  emblem: string | null
  bg: number
  fg: number
  style: ButtonStyle
}

export interface ProfileFacts {
  // When the account was made; absent for a P2P contact, who has no account here.
  createdAt?: number | null
  now: number
  // In a server's context: when this member joined.
  member?: { joinedAt: number }
  // An instance friend of the viewer's account, or a P2P contact of the viewer's identity.
  friend?: boolean
  contact?: boolean
}

export interface ServerFacts {
  createdAt: number
  now: number
  members: number
}

// Dates are compared in the viewer's local calendar (the app passes local offsets; tests UTC).
type Offset = number | ((seconds: number) => number)

export const viewerOffset = (seconds: number) => -new Date(seconds * 1000).getTimezoneOffset()

const ymd = (s: number, offset: Offset) => {
  const minutes = typeof offset === 'function' ? offset(s) : offset
  const d = new Date((s + minutes * 60) * 1000)
  return { y: d.getUTCFullYear(), m: d.getUTCMonth() + 1, d: d.getUTCDate() }
}

const months = [
  'January',
  'February',
  'March',
  'April',
  'May',
  'June',
  'July',
  'August',
  'September',
  'October',
  'November',
  'December',
]
const dates = {
  since: { line1: 'SINCE', prefix: 'Since', emblem: '🕰️', bg: 4 },
  member: { line1: 'MEMBER', prefix: 'Member since', emblem: '🏠', bg: 6 },
  est: { line1: 'EST.', prefix: 'Established', emblem: '🏛️', bg: 4 },
}

function addDate(
  buttons: RetroButton[],
  id: keyof typeof dates,
  seconds: number | null | undefined,
  offset: Offset
) {
  if (seconds == null) return
  const { y, m } = ymd(seconds, offset)
  const month = months[m - 1]
  if (!month) return
  const { prefix, ...face } = dates[id]
  buttons.push({
    id,
    ...face,
    line2: `${month.slice(0, 3).toUpperCase()} ${y}`,
    label: `${prefix} ${month} ${y}`,
    fg: 15,
    style: 'split',
  })
}

// The yearly day of `from` (29 February counts on 28 February in other years).
const anniversary = (from: number, now: number, off: Offset) => {
  const a = ymd(from, off)
  const b = ymd(now, off)
  if (b.y <= a.y) return 0
  const leap = (y: number) => (y % 4 === 0 && y % 100 !== 0) || y % 400 === 0
  const day = a.m === 2 && a.d === 29 && !leap(b.y) ? 28 : a.d
  return a.m === b.m && day === b.d ? b.y - a.y : 0
}
const count = (n: number) => (n >= 10_000 ? `${Math.floor(n / 1000)}K` : n.toLocaleString('en-US'))
const plural = (n: number, one: string, many: string) => (n === 1 ? one : many)

export function profileRetroButtons(f: ProfileFacts, offsetMin: Offset = 0): RetroButton[] {
  const made = f.createdAt ?? null
  const out: RetroButton[] = []
  addDate(out, 'since', made, offsetMin)
  const years = made === null ? 0 : anniversary(made, f.now, offsetMin)
  if (years > 0)
    out.push({
      id: 'cake',
      line1: `${years} ${plural(years, 'YEAR', 'YEARS')}`,
      line2: 'TODAY',
      emblem: '🎂',
      bg: 11,
      fg: 0,
      style: 'bevel',
    })
  addDate(out, 'member', f.member?.joinedAt, offsetMin)
  if (f.friend)
    out.push({
      id: 'friend',
      line1: 'FRIEND',
      line2: null,
      emblem: '🤝',
      bg: 2,
      fg: 15,
      style: 'bevel',
    })
  if (f.contact)
    out.push({
      id: 'contact',
      line1: 'CONTACT',
      line2: null,
      emblem: '📇',
      bg: 5,
      fg: 15,
      style: 'bevel',
    })
  return out
}

export function serverRetroButtons(f: ServerFacts, offsetMin: Offset = 0): RetroButton[] {
  const out: RetroButton[] = []
  addDate(out, 'est', f.createdAt, offsetMin)
  out.push({
    id: 'members',
    line1: count(f.members),
    line2: plural(f.members, 'MEMBER', 'MEMBERS'),
    emblem: null,
    bg: 0,
    fg: 10,
    style: 'flat',
  })
  if (anniversary(f.createdAt, f.now, offsetMin) > 0)
    out.push({
      id: 'cake',
      line1: 'BIRTHDAY',
      line2: 'TODAY',
      emblem: '🎂',
      bg: 11,
      fg: 0,
      style: 'bevel',
    })
  out.push(anywhere())
  return out
}

export const anywhere = (): RetroButton => ({
  id: 'any',
  line1: 'BEST VIEWED',
  line2: 'ANYWHERE',
  emblem: null,
  bg: 7,
  fg: 0,
  style: 'bevel',
})

// The accessible name: the button's text as words.
export const retroButtonLabel = (b: Pick<RetroButton, 'line1' | 'line2' | 'label'>) =>
  b.label ??
  [b.line1, b.line2]
    .filter(Boolean)
    .join(' ')
    .toLowerCase()
    .replace(/^./, c => c.toUpperCase())

// Words a web button may never use, so a later "make your own" design can reserve them too.
export const SECURITY_WORDS = [
  'encrypt',
  'e2e',
  'secure',
  'private',
  'verified',
  'verify',
  'confirmed',
  'official',
  'admin',
  'mod',
  'moderator',
  'staff',
  'operator',
  'owner',
  'founder',
  'creator',
  'p2p',
  'peer',
  'trusted',
  'safe',
]
export const SECURITY_EMBLEMS = ['🔒', '🔐', '🔏', '🔑', '🛡️', '✅', '☑️', '✔️', '🛰️', '👑', '⭐']

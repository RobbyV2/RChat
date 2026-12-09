// Pairing a new device with an old one over a relay that sees only public values, through the
// crypto module. The new device offers (`Offer`), the old one joins (`Joined`), both get the
// digits (`Checked`), and only after this side's person confirms (`Confirmed`) and the other
// side's confirmation checks is there a `Paired`. Sealed frames come only from a `Link` of a
// `Paired`, so nothing is sealed before both people said the digits match.
import { fromBase64Url, toBase64Url } from '../bytes'
import {
  roles,
  type MoveChecked,
  type MoveJoin,
  type MoveLink,
  type MoveLinking,
  type MoveOffer,
  type MovePaired,
} from '../crypto/load'
import { isRefused, stepped, type Refusal } from '../crypto/suite'
import { Secret, TO_CRYPTO } from '../secret'

export const FRAME = { hello: 1, reply: 2, reveal: 3, confirm: 4, link: 5, sealed: 6 } as const
export type FrameKind = keyof typeof FRAME

const KINDS = Object.entries(FRAME) as [FrameKind, number][]

// The kind of a pairing frame, or null for a kind this build does not know (ignored).
export const frameKind = (frame: Uint8Array): FrameKind | null =>
  KINDS.find(([, id]) => id === frame[0])?.[0] ?? null

export type Refused = { refused: Refusal }
export { isRefused }

const CROCKFORD = '0123456789ABCDEFGHJKMNPQRSTVWXYZ'
export const CODE_LEN = 8

// A typed code as the site knows it: upper case, no separators, O read as 0 and I or L as 1.
export const normalizeCode = (text: string): string | null => {
  const code = text.toUpperCase().replace(/[\s-]/g, '').replace(/O/g, '0').replace(/[IL]/g, '1')
  return code.length === CODE_LEN && [...code].every(c => CROCKFORD.includes(c)) ? code : null
}

export const showCode = (code: string) => `${code.slice(0, 4)}-${code.slice(4)}`

const QR_PREFIX = 'rchat-move:1:'
const SLOT = /^[A-Za-z0-9_-]{22}$/
const FP = /^[A-Za-z0-9_-]{22}$/

export interface Scanned {
  origin: string
  slot: string
  fingerprint: Uint8Array
}

export const qrText = (origin: string, slot: string, fingerprint: Uint8Array) =>
  `${QR_PREFIX}${origin}:${slot}:${toBase64Url(fingerprint)}`

// A scanned move code, or null when the text is something else.
export const parseQr = (text: string): Scanned | null => {
  if (!text.startsWith(QR_PREFIX)) return null
  const parts = text.slice(QR_PREFIX.length).split(':')
  if (parts.length < 4) return null
  const fp = parts.pop() ?? ''
  const slot = parts.pop() ?? ''
  const origin = parts.join(':')
  if (!SLOT.test(slot) || !FP.test(fp)) return null
  try {
    const url = new URL(origin)
    if (url.origin !== origin || !/^https?:$/.test(url.protocol)) return null
  } catch {
    return null
  }
  return { origin, slot, fingerprint: fromBase64Url(fp) }
}

const made: unique symbol = Symbol('move')

const step = <T>(run: () => T): T | Refused => stepped(run)

export class Offer {
  readonly #offer: MoveOffer

  constructor(key: typeof made, offer: MoveOffer) {
    if (key !== made) throw new TypeError('offers come from Offer.create')
    this.#offer = offer
  }

  static create(): Offer | Refused {
    const offer = step(() => new (roles().MoveOffer)())
    return isRefused(offer) ? offer : new Offer(made, offer)
  }

  // Fixed randomness, for known-answer tests only.
  static fromParts(seed: Uint8Array, nonce: Uint8Array): Offer {
    return new Offer(made, roles().MoveOffer.fromParts(seed, nonce))
  }

  hello(): Uint8Array {
    return this.#offer.hello()
  }

  fingerprint(): Uint8Array {
    return this.#offer.fingerprint()
  }

  qr(origin: string, slot: string): string {
    return qrText(origin, slot, this.fingerprint())
  }

  // Takes the old device's reply. The offer is used up either way.
  answer(origin: string, slot: string, reply: Uint8Array): Checked | Refused {
    const checked = step(() => this.#offer.answer(origin, slot, reply))
    return isRefused(checked) ? checked : new Checked(made, checked)
  }
}

export class Joined {
  readonly #join: MoveJoin

  constructor(key: typeof made, join: MoveJoin) {
    if (key !== made) throw new TypeError('joins come from Joined.start')
    this.#join = join
  }

  // Answers the new device's first frame. With the fingerprint of a scanned code, a first frame
  // from another key is refused as invalid.
  static start(hello: Uint8Array, scanned: Uint8Array | null): Joined | Refused {
    const join = step(() => new (roles().MoveJoin)(hello, scanned))
    return isRefused(join) ? join : new Joined(made, join)
  }

  // Fixed randomness, for known-answer tests only.
  static withParts(
    hello: Uint8Array,
    scanned: Uint8Array | null,
    randomness: Uint8Array,
    nonce: Uint8Array
  ): Joined {
    return new Joined(made, roles().MoveJoin.withParts(hello, scanned, randomness, nonce))
  }

  reply(): Uint8Array {
    return this.#join.reply()
  }

  // Takes the revealed nonce, refused as invalid unless it was committed to.
  reveal(origin: string, slot: string, frame: Uint8Array): Checked | Refused {
    const checked = step(() => this.#join.reveal(origin, slot, frame))
    return isRefused(checked) ? checked : new Checked(made, checked)
  }
}

export class Checked {
  readonly #checked: MoveChecked
  readonly digits: string

  constructor(key: typeof made, checked: MoveChecked) {
    if (key !== made) throw new TypeError('checks come from a pairing')
    this.#checked = checked
    this.digits = checked.digits()
  }

  // The new device's next frame, or null on the old device.
  reveal(): Uint8Array | null {
    const frame = this.#checked.reveal()
    return frame.length > 0 ? frame : null
  }

  // This side's person says the digits match: the frame to send, and the state that waits for
  // the other side's.
  confirm(): Confirmed {
    return new Confirmed(made, this.#checked, this.#checked.confirm())
  }

  // Abandons the pairing.
  free() {
    this.#checked.free()
  }
}

export class Confirmed {
  readonly #checked: MoveChecked
  readonly frame: Uint8Array

  constructor(key: typeof made, checked: MoveChecked, frame: Uint8Array) {
    if (key !== made) throw new TypeError('confirmations come from Checked.confirm')
    this.#checked = checked
    this.frame = frame
  }

  // The pair, once the other side's confirmation checks. Used up either way.
  paired(theirs: Uint8Array): Paired | Refused {
    const paired = step(() => this.#checked.paired(theirs))
    return isRefused(paired) ? paired : new Paired(made, paired)
  }
}

export type Role = 'new' | 'old'

export interface Redeem {
  // The verifying key a grant is bound to, base64url.
  key: string
  // The tag that binds a grant to this pairing and account, base64url.
  pairing: string
}

export class Paired {
  readonly #paired: MovePaired
  readonly role: Role

  constructor(key: typeof made, paired: MovePaired) {
    if (key !== made) throw new TypeError('pairs come from a confirmation')
    this.#paired = paired
    this.role = paired.role() === 1 ? 'new' : 'old'
  }

  // The pair, to keep for this tab across a reload.
  export(): Secret<Uint8Array> {
    return Secret.of(this.#paired.export())
  }

  static restore(saved: Secret<Uint8Array>): Paired | Refused {
    const paired = step(() => roles().MovePaired.restore(saved.reveal(TO_CRYPTO)))
    return isRefused(paired) ? paired : new Paired(made, paired)
  }

  // What the old device sends with a grant request for one account.
  grantBinding(origin: string, username: string): Redeem {
    const signer = this.#paired.redeemSigner(origin, username)
    try {
      return {
        key: toBase64Url(signer.publicKey()),
        pairing: toBase64Url(this.#paired.tag(origin, username)),
      }
    } finally {
      signer.free()
    }
  }

  // The new device's signature that redeems grant `grant` for one account, base64url.
  redeem(origin: string, username: string, grant: string): string {
    const signer = this.#paired.redeemSigner(origin, username)
    try {
      const tag = this.#paired.tag(origin, username)
      return toBase64Url(signer.sign(roles().moveRedeemMessage(origin, grant, tag)))
    } finally {
      signer.free()
    }
  }

  // A 32-byte key for one purpose of this pair.
  secretFor(label: string): Secret<Uint8Array> {
    return Secret.of(this.#paired.secretFor(label))
  }

  // The bytes of the key for one purpose, for the cipher that takes them.
  keyFor(label: string): Uint8Array {
    return this.secretFor(label).reveal(TO_CRYPTO)
  }

  // Starts one connection's keys.
  link(): Linking | Refused {
    const linking = step(() => this.#paired.link())
    return isRefused(linking) ? linking : new Linking(made, linking)
  }

  // A fixed nonce, for known-answer tests only.
  linkWith(nonce: Uint8Array): Linking {
    return new Linking(made, this.#paired.linkWith(nonce))
  }

  free() {
    this.#paired.free()
  }
}

export class Linking {
  readonly #linking: MoveLinking
  readonly frame: Uint8Array

  constructor(key: typeof made, linking: MoveLinking) {
    if (key !== made) throw new TypeError('links come from Paired.link')
    this.#linking = linking
    this.frame = linking.frame()
  }

  finish(theirs: Uint8Array): Link | Refused {
    const link = step(() => this.#linking.finish(theirs))
    return isRefused(link) ? link : new Link(made, link)
  }
}

export class Link {
  readonly #link: MoveLink

  constructor(key: typeof made, link: MoveLink) {
    if (key !== made) throw new TypeError('links come from Linking.finish')
    this.#link = link
  }

  // Seals the next frame; `last` ends this direction.
  seal(plain: Uint8Array, last = false): Uint8Array | Refused {
    return step(() => this.#link.seal(plain, last))
  }

  // Opens the next frame from the other side, refused when out of order or changed.
  open(frame: Uint8Array): Uint8Array | Refused {
    return step(() => this.#link.open(frame))
  }

  ended(): boolean {
    return this.#link.ended()
  }

  free() {
    this.#link.free()
  }
}

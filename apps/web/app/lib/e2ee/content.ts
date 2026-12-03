// Encrypted messages on the page: what a stored message shows once opened, and the inner payload
// a new one carries. The keys stay in the worker; the page names the place and the signer.
import type { Message } from '../api/gen'
import type { PollDef } from '../p2p/polls'
import type { FileKey } from './file_seal'
import { b64u, hex, unb64u } from './bytes'
import { cleanText, decodeEnvelope, type AadFields, type Inner, type Opened } from './envelope'

export const PLACEHOLDER = 'This message is end-to-end encrypted. Update the app to read it.'

export type Failure = 'decrypt' | 'verify' | 'missing_epoch' | 'unknown_kind'

export type Shown =
  | { kind: 'ok'; text: string; inner: Inner; mismatch: boolean }
  | { kind: 'pending' }
  | { kind: 'failed'; reason: Failure }

export interface ContentDeps {
  open: (
    f: AadFields,
    env: string,
    frank: string,
    signer: { pub: Uint8Array; username: string; device: string }
  ) => Promise<Opened | { ok: false; reason: 'missing_epoch' }>
  // The signature key of `username`'s device `device` as the directory lists it, revoked ones
  // included; null when it lists none.
  signerOf: (username: string, device: string) => Promise<Uint8Array | null>
}

const shownOf = (o: Opened | { ok: false; reason: 'missing_epoch' }): Shown => {
  if (!o.ok && o.reason !== 'sender')
    return {
      kind: 'failed',
      reason:
        o.reason === 'missing_epoch'
          ? 'missing_epoch'
          : o.reason === 'signature' || o.reason === 'frank' || o.reason === 'timer'
            ? 'verify'
            : 'decrypt',
    }
  const inner = o.inner
  if (inner.k !== 'msg' || typeof inner.text !== 'string')
    return { kind: 'failed', reason: 'unknown_kind' }
  return { kind: 'ok', text: inner.text, inner, mismatch: !o.ok }
}

// Opens a stored encrypted DM message.
export async function openMessage(m: Message, d: ContentDeps): Promise<Shown> {
  const e = m.e2ee
  if (!e || m.dm_id === null) return { kind: 'failed', reason: 'decrypt' }
  const bytes = unb64u(e.env)
  const header = bytes && decodeEnvelope(bytes)
  if (!header) return { kind: 'failed', reason: 'decrypt' }
  const pub = await d.signerOf(m.author.username, e.device)
  if (!pub) return { kind: 'failed', reason: 'verify' }
  const f: AadFields = {
    group: e.group,
    epoch: e.epoch,
    leaf: e.sender_leaf,
    timer: e.timer,
    window: header.window,
    row: 1,
    scope: `d:${m.dm_id}`,
    threadRoot: 0,
    target: 0,
  }
  return shownOf(
    await d.open(f, e.env, e.frank, { pub, username: m.author.username, device: e.device })
  )
}

export interface InnerFrom {
  username: string
  device: string
  now: number
  random?: (n: number) => Uint8Array
}

// The fields every inner payload of kind `k` carries, with a new id and franking key.
export const innerOf = (k: string, o: InnerFrom, fields: Record<string, unknown>): Inner => {
  const random = o.random ?? (n => crypto.getRandomValues(new Uint8Array(n)))
  return {
    v: 1,
    k,
    id: hex(random(16)),
    ts: o.now,
    from: { u: o.username, d: o.device },
    exp: 0,
    fk: b64u(random(32)),
    ...fields,
  }
}

// The inner payload of a new message; `poll` makes it a poll whose question is `text`.
export const messageInner = (
  o: InnerFrom & { text: string; replyTo: number | null; poll?: PollDef; file?: FileKey }
): Inner =>
  innerOf('msg', o, {
    text: cleanText(o.text),
    mentions: [],
    group_mentions: [],
    ...(o.replyTo !== null ? { reply_to: o.replyTo } : {}),
    ...(o.poll ? { poll: o.poll } : {}),
    ...(o.file ? { file: o.file } : {}),
  })

export const failedText = (r: Failure) =>
  r === 'unknown_kind'
    ? 'Update the app to see this message'
    : r === 'verify'
      ? "This message couldn't be verified"
      : "This message couldn't be decrypted"

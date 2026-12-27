// Mixed Letter signing material always comes from the account's own instance.
// A signed object can name another host, never a network address to dial.
import { fromBinary } from '@bufbuild/protobuf'
import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { sha256 } from '../crypto/hash'
import { verifyUnder } from '../crypto/sig'
import { SUITE } from '../crypto/suite'
import {
  SealBodySchema,
  SealSchema,
  type LetterObject,
  type LetterCore,
} from '../fed/gen/rchat/fed/v1/letters_pb'
import { Issuer, verifyBinding } from '../identity/binding'
import { b64u, concat, fromB64u, fromUtf8, utf8 } from '../p2p/canonical'
import { badSignature } from '../p2p/strike'
import { parseQualified } from '../qualified'
import { jsonObject, parseJson } from '../schema'
import { downloadMixed, type SignedFile } from './mixed_files'
import { keepsPhotoDetails } from '../photo_details'
import type { forwardInput } from './forward'
import type { CreatedLetter } from '../api/gen'

export interface Submission {
  object: string
  bcc: string[]
  path: string[]
  snapshots?: string[]
  files: string[]
  carrier?: string
}
export interface IssuerKeys {
  issuer: string
  keys: { kid: string; public: string }[]
}
export type CarrierForward = ReturnType<typeof forwardInput> & { carrier: string; salt: string }
export type CarrierResult = CreatedLetter & { object?: string | null; snapshots?: string[] }
export interface MixedBridge {
  forward?: (body: CarrierForward) => Promise<CarrierResult>
  author: string
  upload?: (file: File) => Promise<string>
  file?: (cid: string, id: string, ord: number, meta: SignedFile) => Promise<File>
  keys: (host: string) => Promise<IssuerKeys>
  submit: (
    body: Submission
  ) => Promise<{ created: CreatedLetter; path: string[]; snapshots?: string[] }>
}

export function accountBridge(account: AccountSession, username: string): MixedBridge {
  const host = account.conn.info?.host ?? account.conn.host
  const mark = account.lifetime.sessionMark()
  const check = () => {
    const s = account.store.getState()
    if (
      s.me?.username !== username ||
      account.lifetime.sessionMark() !== mark ||
      s.guest ||
      (account.conn.info?.host ?? account.conn.host) !== host
    )
      throw new Error('This account changed. Reopen Letters.')
  }
  const saved = new Map<string, { until: number; keys: Promise<IssuerKeys> }>()
  return {
    author: username + '@' + host,
    keys: async host => {
      check()
      const now = account.time.now()
      const old = saved.get(host)
      if (old && old.until > now) return old.keys
      const keys = sendTo(account, ask.call(ops.fed_letter_keys, { path: { host } }))
      if (saved.size >= 32) saved.clear()
      saved.set(host, { until: now + 300_000, keys })
      try {
        return await keys
      } catch (e) {
        saved.delete(host)
        throw e
      }
    },
    upload: async file => {
      check()
      const uploaded = await sendTo(
        account,
        ask.uploadMedia(file, null, { keep: keepsPhotoDetails(account.conn, username) })
      )
      check()
      return uploaded.id
    },
    file: (cid, id, ord, meta) => {
      check()
      return downloadMixed(account, cid, id, ord, meta)
    },
    forward: async body => {
      check()
      const result = await sendTo(account, ask.call(ops.letters_forward, { body }))
      check()
      return result
    },
    submit: async body => {
      check()
      const result = await sendTo(account, ask.call(ops.letters_mixed_send, { body }))
      check()
      return result
    },
  }
}

async function trusted(bridge: MixedBridge, host: string) {
  const { issuer, keys } = await bridge.keys(host)
  if (Issuer.accept(issuer, true).host !== host) throw badSignature('letter issuer')
  const ids = new Set<string>()
  return {
    issuer,
    keys: keys.map(({ kid, public: pub }) => {
      const key = fromB64u(pub)
      const kty = 'RC-H1'
      if (
        key[0] !== SUITE.h1 ||
        ids.has(kid) ||
        b64u(sha256(utf8(JSON.stringify({ kty, pub })))) !== kid
      )
        throw badSignature('letter issuer key')
      ids.add(kid)
      return { kid, pub, kty }
    }),
  }
}

export async function checkBadge(
  bridge: MixedBridge,
  token: string,
  ik: string,
  now: number,
  author?: string
) {
  const read = parseJson(fromUtf8(fromB64u(token.split('.')[1])), jsonObject)
  if (!read.ok || typeof read.value.iss !== 'string') throw badSignature('letter badge')
  const host = Issuer.accept(read.value.iss, true).host
  if (author && parseQualified(author).host !== host) throw badSignature('letter carrier')
  const keys = await trusted(bridge, host)
  const claims = await verifyBinding(token, { ik, host, keys, now: new Date(now * 1000) })
  if (
    claims.iss !== keys.issuer ||
    (author && claims.sub !== author) ||
    claims.exp <= now ||
    claims.exp <= claims.iat
  )
    throw badSignature('letter badge')
}

export async function checkInstance(
  bridge: MixedBridge,
  object: Pick<LetterObject, 'id' | 'seal'>,
  core: LetterCore,
  typ: 'msg' | 'snap' = 'msg'
) {
  const host = parseQualified(core.author).host
  if (!host) throw badSignature('letter author')
  const seal = fromBinary(SealSchema, object.seal)
  const body = fromBinary(SealBodySchema, seal.body)
  if (
    body.typ !== typ ||
    body.sub !== core.author ||
    body.uid !== core.uid ||
    body.id !== object.id
  )
    throw badSignature('letter seal')
  const { issuer, keys } = await trusted(bridge, host)
  const key = keys.find(k => k.kid === seal.kid)
  if (
    !key ||
    body.iss !== issuer ||
    !verifyUnder(
      SUITE.h1,
      fromB64u(key.pub),
      concat(utf8('rchat-letter-seal2\0'), seal.body),
      seal.sig
    ).ok
  )
    throw badSignature('letter seal')
}

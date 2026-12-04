import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { hybrid } from './fixtures/hybrid_keys'
import { historyPubOf } from '../e2ee/profile'
import { b64u, hex, unhex, utf8 } from '../e2ee/bytes'
import {
  aadBytes,
  contentKey,
  decodeEnvelope,
  encodeEnvelope,
  frankOf,
  open,
  plaintext,
  scopeSecret,
  seal,
  sigInput,
  type AadFields,
  type Inner,
  type Row,
  type Scope,
} from '../e2ee/envelope'
import { deleteAt, step, timerKey } from '../e2ee/ephemeral'
import type { Pad } from '../e2ee/notices'
import {
  accountBytes,
  bindBytes,
  certBytes,
  decodeRChatGroup,
  encodeRChatGroup,
  replaceBytes,
  revokeBytes,
  rotateBytes,
  viewsetHash,
  type RChatGroupFields,
} from '../e2ee/certs'
import { chainOk, noticeHash, noticeSigInput, parseNotice } from '../e2ee/notices'

const DIR = join(
  fileURLToPath(new URL('.', import.meta.url)),
  '../../../../../crates/e2ee/tests/vectors'
)

const vector = <I, O>(id: string) =>
  JSON.parse(readFileSync(join(DIR, `${id}.json`), 'utf8')) as { id: string; in: I; out: O }

const bytes = (s: string) => {
  const b = unhex(s)
  if (!b) throw new Error('not hex')
  return b
}

// The signature the vector records: made again from the seed, and accepted under the key.
const signed = (seed: Uint8Array, message: Uint8Array) => {
  const sig = hybrid.sign(message, seed)
  expect(hybrid.verify(sig, message, hybrid.getPublicKey(seed))).toBe(true)
  return hex(sig)
}

test('V10: certificate, account, revocation, rotation, bind and replace bytes', () => {
  const v = vector<
    {
      aek_seed: string
      new_aek_seed: string
      device_seed: string
      history_seed: string
      username: string
      device_id: string
      new_device_id: string
      issued_at: number
      identity_seq: number
      approved_only: boolean
      at: number
      new_seq: number
      nonce: string
    },
    Record<string, string>
  >('v10')
  const i = v.in
  const aek = bytes(i.aek_seed)
  const device = bytes(i.device_seed)
  const aekPub = hybrid.getPublicKey(aek)
  const newAekPub = hybrid.getPublicKey(bytes(i.new_aek_seed))
  const signaturePub = hybrid.getPublicKey(device)
  const historyPub = historyPubOf(bytes(i.history_seed))
  const cert = certBytes(
    'd',
    i.username,
    i.device_id,
    signaturePub,
    historyPub,
    i.issued_at,
    i.identity_seq
  )
  const account = accountBytes(i.username, i.approved_only, i.at)
  const revoke = revokeBytes(i.username, i.device_id, i.at)
  const rotate = rotateBytes(i.username, aekPub, newAekPub, i.new_seq)
  const bind = bindBytes(i.username, i.device_id, i.nonce)
  const replace = replaceBytes(i.username, i.device_id, i.new_device_id)
  const out: Record<string, string> = {
    aek_pub: hex(aekPub),
    new_aek_pub: hex(newAekPub),
    signature_pub: hex(signaturePub),
    history_pub: hex(historyPub),
    cert_bytes: hex(cert),
    cert_sig: signed(aek, cert),
    account_bytes: hex(account),
    account_sig: signed(aek, account),
    revoke_bytes: hex(revoke),
    revoke_sig: signed(aek, revoke),
    rotate_bytes: hex(rotate),
    rotate_sig: signed(aek, rotate),
    bind_bytes: hex(bind),
    bind_sig: signed(device, bind),
    replace_bytes: hex(replace),
    replace_sig: signed(device, replace),
  }
  expect(out).toEqual(v.out)
})

test('V11: notice signatures, the chain of three and a change of managers', () => {
  const v = vector<
    { device_seed: string; bodies: string[] },
    {
      signature_pub: string
      notices: {
        hash: string
        follows: boolean
        sig_input: string
        sig: string
        managers: string[]
      }[]
    }
  >('v11')
  const device = bytes(v.in.device_seed)
  expect(hex(hybrid.getPublicKey(device))).toBe(v.out.signature_pub)
  let prev = ''
  const notices = v.in.bodies.map(text => {
    const body = utf8(text)
    const out = {
      hash: noticeHash(body),
      follows: chainOk(prev, body),
      sig_input: hex(noticeSigInput(body)),
      sig: signed(device, noticeSigInput(body)),
      managers: parseNotice(body)?.settings.managers ?? [],
    }
    prev = out.hash
    return out
  })
  expect(notices).toEqual(v.out.notices)
  expect(notices.every(n => n.follows)).toBe(true)
  expect(notices[1].managers).not.toEqual(notices[0].managers)
})

test('V12: the group binding bytes for every audience', () => {
  const v = vector<
    {
      cases: {
        instance: string
        audience: 1 | 2 | 3
        space_id: string
        generation: number
        compliance: boolean
        public: boolean
        compliance_key: string
      }[]
    },
    { bytes: string[] }
  >('v12')
  expect(new Set(v.in.cases.map(c => c.audience))).toEqual(new Set([1, 2, 3]))
  const fields = v.in.cases.map((c): RChatGroupFields => ({
    instance: c.instance,
    audience: c.audience,
    spaceId: c.space_id,
    generation: c.generation,
    compliance: c.compliance,
    public: c.public,
    complianceKey: b64u(bytes(c.compliance_key)),
  }))
  expect(fields.map(f => hex(encodeRChatGroup(f)))).toEqual(v.out.bytes)
  expect(v.out.bytes.map(b => decodeRChatGroup(bytes(b)))).toEqual(fields)
})

test('V13: the hash of a set of usernames', () => {
  const v = vector<{ cases: string[][] }, { hashes: string[] }>('v13')
  expect(v.in.cases.map(viewsetHash)).toEqual(v.out.hashes)
})

interface PlaceIn {
  group_id: string
  epoch: number
  sender_leaf: number
  timer: number
  window: number
  row: number
  scope: string
  thread_root: number
  target: number
}

const placeOf = (c: PlaceIn): AadFields => ({
  group: c.group_id,
  epoch: c.epoch,
  leaf: c.sender_leaf,
  timer: c.timer,
  window: c.window,
  row: c.row as Row,
  scope: c.scope as Scope,
  threadRoot: c.thread_root,
  target: c.target,
})

test('V1: the scope secret and the content key', () => {
  const v = vector<
    { content_secret: string; scope: string; sender_leaf: number },
    { scope_secret: string; content_key: string }
  >('v1')
  const secret = scopeSecret(bytes(v.in.content_secret), v.in.scope as Scope)
  expect({
    scope_secret: hex(secret),
    content_key: hex(contentKey(secret, v.in.sender_leaf)),
  }).toEqual(v.out)
})

test('V2: the padded plaintext and the envelope, without and with a timer', async () => {
  const v = vector<
    {
      cases: (PlaceIn & {
        root: string
        nonce: string
        inner: string
        device_seed: string
        pad: Pad
      })[]
    },
    { cases: { aad: string; sig: string; plaintext: string; envelope: string; base64: string }[] }
  >('v2')
  expect(v.in.cases.map(c => [c.timer, c.window, c.pad])).toEqual([
    [0, 0, 'standard'],
    [3600, 5, 'standard'],
    [0, 0, 'large'],
    [0, 0, 'off'],
  ])
  for (const [n, c] of v.in.cases.entries()) {
    const want = v.out.cases[n]
    const f = placeOf(c)
    const aad = aadBytes(f)
    const raw = utf8(c.inner)
    const seed = bytes(c.device_seed)
    const sig = hybrid.sign(sigInput(aad, raw), seed)
    expect(hex(aad)).toBe(want.aad)
    expect(hex(sig)).toBe(want.sig)
    expect(hex(plaintext(raw, sig, c.pad)!)).toBe(want.plaintext)
    const inner = JSON.parse(c.inner) as Inner
    expect(JSON.stringify(inner)).toBe(c.inner)
    const root = bytes(c.root)
    const sealed = await seal({
      root,
      f,
      inner,
      sign: async m => hybrid.sign(m, seed),
      pad: c.pad,
      nonce: bytes(c.nonce),
    })
    expect(sealed!.env).toBe(want.base64)
    expect(want.base64).toBe(b64u(bytes(want.envelope)))
    const header = decodeEnvelope(bytes(want.envelope))!
    expect(hex(encodeEnvelope(header))).toBe(want.envelope)
    const signer = { pub: hybrid.getPublicKey(seed), username: inner.from.u, device: inner.from.d }
    const opened = await open({ root, env: want.base64, f, frank: sealed!.frank, signer })
    expect(opened).toMatchObject({ ok: true, inner })
  }
})

test('V3: the franking commitment', () => {
  const v = vector<{ cases: (PlaceIn & { fk: string; inner: string })[] }, { franks: string[] }>(
    'v3'
  )
  expect(v.in.cases.map(c => frankOf(bytes(c.fk), aadBytes(placeOf(c)), utf8(c.inner)))).toEqual(
    v.out.franks
  )
})

test('V16: the timer keys, their ratchet and the time each window key is deleted', () => {
  const v = vector<
    { ephemeral_root: string; start: number; timers: number[]; windows: number },
    {
      timers: {
        timer: number
        windows: { key: string; delete_at: number; delete_at_derived_early: number }[]
      }[]
    }
  >('v16')
  const { start } = v.in
  const timers = v.in.timers.map(timer => {
    let key = timerKey(bytes(v.in.ephemeral_root), timer)
    const windows = Array.from({ length: v.in.windows }, (_, w) => {
      const row = {
        key: hex(key),
        delete_at: deleteAt(start, timer, w, start + w * timer),
        delete_at_derived_early: deleteAt(start, timer, w, start),
      }
      key = step(key)
      return row
    })
    return { timer, windows }
  })
  expect({ timers }).toEqual(v.out)
})

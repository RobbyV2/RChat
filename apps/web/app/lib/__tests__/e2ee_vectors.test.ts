import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { ed25519 } from '@noble/curves/ed25519.js'
import { b64u, hex, unhex, utf8 } from '../e2ee/bytes'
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
  const sig = ed25519.sign(message, seed)
  expect(ed25519.verify(sig, message, ed25519.getPublicKey(seed))).toBe(true)
  return hex(sig)
}

test('V10: certificate, account, revocation, rotation, bind and replace bytes', () => {
  const v = vector<
    {
      aek_seed: string
      new_aek_seed: string
      device_seed: string
      history_pub: string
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
  const aekPub = ed25519.getPublicKey(aek)
  const newAekPub = ed25519.getPublicKey(bytes(i.new_aek_seed))
  const signaturePub = ed25519.getPublicKey(device)
  const cert = certBytes(
    'd',
    i.username,
    i.device_id,
    signaturePub,
    bytes(i.history_pub),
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
  expect(hex(ed25519.getPublicKey(device))).toBe(v.out.signature_pub)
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

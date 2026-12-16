import { describe, expect, test } from 'bun:test'
import { hybrid } from './fixtures/hybrid_keys'
import type { Directory } from '../api/gen'
import { b64u } from '../e2ee/bytes'
import { accountBytes, certBytes, type Kind, type RChatGroupFields } from '../e2ee/certs'
import {
  checkLeaves,
  directoryTrust,
  type PolicyCtx,
  type PolicyLeaf,
  type TrustView,
} from '../e2ee/leaf_policy'

const seed = (n: number) => new Uint8Array(32).fill(n)
const pub = (n: number) => b64u(hybrid.getPublicKey(seed(n)))
const id = (n: number) => n.toString(16).padStart(32, '0')

const AEK = { alice: 1, bob: 2 } as const
const COMPLIANCE = 9

const device = (
  kind: Kind,
  username: string,
  n: number,
  signer: number | null,
  state = 'active'
): Directory['devices'][number] => {
  const sigPub = hybrid.getPublicKey(seed(100 + n))
  const historyPub = hybrid.getPublicKey(seed(200 + n))
  const bytes = certBytes(kind, username, id(n), sigPub, historyPub, 1_000, 1)
  return {
    id: id(n),
    kind: kind === 'c' ? 'compliance' : 'device',
    username,
    state,
    label: null,
    created_at: 1,
    approved_at: signer === null ? null : 1,
    revoked_at: null,
    revoked_reason: null,
    signature_pub: b64u(sigPub),
    history_pub: b64u(historyPub),
    cert:
      signer === null
        ? null
        : { issued_at: 1_000, identity_seq: 1, sig: b64u(hybrid.sign(bytes, seed(signer))) },
  }
}

const leafOf = (d: Directory['devices'][number], kind: Kind = 'd'): PolicyLeaf => ({
  leaf: null,
  kind,
  username: d.username,
  device: d.id,
  signaturePub: d.signature_pub,
})

const dir = (
  username: keyof typeof AEK,
  devices: Directory['devices'],
  approvedOnly = false
): Directory => ({
  identity_pub: pub(AEK[username]),
  identity_seq: 1,
  rotations: [],
  devices,
  account: {
    approved_only: approvedOnly,
    at: 5,
    sig: b64u(hybrid.sign(accountBytes(username, approvedOnly, 5), seed(AEK[username]))),
  },
})

const aliceLaptop = device('d', 'alice', 1, AEK.alice)
const alicePhone = device('d', 'alice', 2, null, 'pending')
const bobLaptop = device('d', 'bob', 3, AEK.bob)
const bobNew = device('d', 'bob', 4, null, 'pending')
const carolLaptop = device('d', 'carol', 5, null)
const compliance = device('c', '-', 6, COMPLIANCE)

const group = (o: Partial<RChatGroupFields> = {}): RChatGroupFields => ({
  instance: 'chat.example.com',
  audience: 1,
  spaceId: 'ab'.repeat(16),
  generation: 1,
  compliance: false,
  public: false,
  complianceKey: '',
  ...o,
})

const ctx = (o: Partial<PolicyCtx> = {}, approvedOnly = false): PolicyCtx => ({
  group: group(),
  dmParticipants: ['alice', 'bob'],
  serverPublicNow: false,
  directory: async username =>
    username === 'alice'
      ? dir('alice', [aliceLaptop, alicePhone])
      : username === 'bob'
        ? dir('bob', [bobLaptop, bobNew], approvedOnly)
        : username === '-'
          ? {
              identity_pub: null,
              identity_seq: null,
              account: null,
              rotations: [],
              devices: [compliance],
            }
          : null,
  trust: directoryTrust,
  self: 'alice',
  selfDevice: aliceLaptop.id,
  selfKey: aliceLaptop.signature_pub,
  ...o,
})

describe('the leaf policy', () => {
  test('approved devices of the participants pass without holds', async () => {
    expect(await checkLeaves([leafOf(aliceLaptop), leafOf(bobLaptop)], ctx())).toEqual({
      ok: true,
      holds: { dmUnapproved: [], ownUnapproved: [], serverUnapproved: 0 },
    })
  })

  test('a changed credential or key stops the group (rule 1)', async () => {
    expect(await checkLeaves([{ ...leafOf(bobLaptop), changedKey: true }], ctx())).toEqual({
      ok: false,
      rule: 1,
    })
  })

  test('an identity that does not parse stops the group (rule 2)', async () => {
    const bad = { ...leafOf(bobLaptop), username: '-' }
    expect(await checkLeaves([bad], ctx())).toEqual({ ok: false, rule: 2 })
  })

  test('a guest is never in a DM, and in a server only while it is public (rule 4)', async () => {
    const guest: PolicyLeaf = {
      leaf: 3,
      kind: 'g',
      username: '-',
      device: id(7),
      signaturePub: 'k',
    }
    expect(await checkLeaves([guest], ctx())).toEqual({ ok: false, rule: 4 })
    const server = { dmParticipants: undefined, group: group({ audience: 2, public: true }) }
    expect(await checkLeaves([guest], ctx(server))).toEqual({ ok: false, rule: 4 })
    expect((await checkLeaves([guest], ctx({ ...server, serverPublicNow: true }))).ok).toBe(true)
  })

  test('the compliance member needs the group flag and a certificate under its key (rule 5)', async () => {
    const leaf = leafOf(compliance, 'c')
    expect(await checkLeaves([leaf], ctx())).toEqual({ ok: false, rule: 5 })
    const flagged = group({ compliance: true, complianceKey: pub(COMPLIANCE) })
    expect((await checkLeaves([leaf], ctx({ group: flagged }))).ok).toBe(true)
    const other = group({ compliance: true, complianceKey: pub(COMPLIANCE + 1) })
    expect(await checkLeaves([leaf], ctx({ group: other }))).toEqual({ ok: false, rule: 5 })
  })

  test('a DM holds only its participants (rule 6)', async () => {
    expect(await checkLeaves([leafOf(carolLaptop)], ctx())).toEqual({ ok: false, rule: 6 })
  })

  test("a peer's new unapproved device holds sends until acknowledged", async () => {
    const seen = await checkLeaves([leafOf(bobNew)], ctx())
    expect(seen).toEqual({
      ok: true,
      holds: { dmUnapproved: [bobNew.id], ownUnapproved: [], serverUnapproved: 0 },
    })
    const trust: TrustView = { ...directoryTrust, acked: d => d === bobNew.id }
    expect(await checkLeaves([leafOf(bobNew)], ctx({ trust }))).toEqual({
      ok: true,
      holds: { dmUnapproved: [], ownUnapproved: [], serverUnapproved: 0 },
    })
  })

  test("the account's own unapproved device raises the alarm, this one does not", async () => {
    const seen = await checkLeaves([leafOf(aliceLaptop), leafOf(alicePhone)], ctx())
    expect(seen.ok && seen.holds.ownUnapproved.map(l => l.device)).toEqual([alicePhone.id])
  })

  test('a leaf naming this device with another key stops the group (rule 1)', async () => {
    const impostor = { ...leafOf(aliceLaptop), signaturePub: pub(51) }
    expect(await checkLeaves([leafOf(bobLaptop), impostor], ctx())).toEqual({ ok: false, rule: 1 })
    expect((await checkLeaves([leafOf(aliceLaptop)], ctx())).ok).toBe(true)
  })

  test('a key the device does not sign with is unapproved', async () => {
    const forged = { ...leafOf(bobLaptop), signaturePub: pub(50) }
    const seen = await checkLeaves([forged], ctx())
    expect(seen.ok && seen.holds.dmUnapproved).toEqual([bobLaptop.id])
  })

  test('unapproved devices are counted in servers', async () => {
    const server = { dmParticipants: undefined, group: group({ audience: 2 }) }
    const seen = await checkLeaves([leafOf(bobNew), leafOf(carolLaptop)], ctx(server))
    expect(seen.ok && seen.holds.serverUnapproved).toBe(2)
  })

  test('an account that only lets approved devices read refuses unapproved ones (rule 7)', async () => {
    expect(await checkLeaves([leafOf(bobNew)], ctx({}, true))).toEqual({ ok: false, rule: 7 })
    expect((await checkLeaves([leafOf(bobLaptop)], ctx({}, true))).ok).toBe(true)
    const trust: TrustView = { ...directoryTrust, approvedOnly: u => u === 'bob' }
    expect(await checkLeaves([leafOf(bobNew)], ctx({ trust }))).toEqual({ ok: false, rule: 7 })
  })

  test('a stored identity key wins over the directory', async () => {
    const trust: TrustView = { ...directoryTrust, aek: u => (u === 'bob' ? pub(33) : undefined) }
    const seen = await checkLeaves([leafOf(bobLaptop)], ctx({ trust }))
    expect(seen.ok && seen.holds.dmUnapproved).toEqual([bobLaptop.id])
  })
})

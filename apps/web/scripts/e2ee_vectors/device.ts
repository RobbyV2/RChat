// What the encryption device code makes of fixed inputs: the hash a QR names keys by, the QR
// text, fingerprints, certificates, the alarms about the account's own key and devices, and
// the leaf policy's verdicts. Every key comes from a fixed seed, and the signatures of the
// profile are deterministic, so these are made again on every run and must come out the same.
import type { Device, Directory, RotationRecord } from '../../app/lib/api/gen'
import { b64u } from '../../app/lib/e2ee/bytes'
import {
  accountBytes,
  certBytes,
  encodeRChatGroup,
  rotateBytes,
  type Kind,
  type RChatGroupFields,
} from '../../app/lib/e2ee/certs'
import {
  approveQr,
  certified,
  deviceFingerprint,
  keysHash,
  ownKeyAlarm,
  parseApproveQr,
  unapprovedAlarms,
} from '../../app/lib/e2ee/devices'
import { checkLeaves, type PolicyLeaf } from '../../app/lib/e2ee/leaf_policy'
import { kemPubOf, signWith, signaturePubOf } from '../../app/lib/e2ee/profile'
import { nextLeafMap, type MemberLeaf } from '../../app/lib/e2ee/engine'
import type { StagedCommit } from '../../app/lib/e2ee/mls_client'
import { changedLeaves } from '../../app/lib/e2ee/sync'
import { callSecret, frameKeyBytes } from '../../app/lib/e2ee/frame_keys'
import type { Scope } from '../../app/lib/e2ee/envelope'
import { hex } from '../../app/lib/e2ee/bytes'

export const seed = (n: number) => new Uint8Array(32).fill(n)
export const pub = (n: number) => b64u(signaturePubOf(seed(n)))
const kem = (n: number) => b64u(kemPubOf(seed(n)))
const id = (n: number) => n.toString(16).padStart(32, '0')

const deviceOf = (
  kind: Kind,
  username: string,
  n: number,
  signer: number | null,
  state = 'active'
): Device => {
  const sigPub = signaturePubOf(seed(100 + n))
  const historyPub = kemPubOf(seed(200 + n))
  const bytes = certBytes(kind, username, id(n), sigPub, historyPub, 1_000, 1)
  return {
    id: id(n),
    kind: kind === 'c' ? 'compliance' : 'device',
    username,
    state,
    label: `Device ${n}`,
    created_at: 1_700_000_000 + n,
    approved_at: signer === null ? null : 1,
    revoked_at: null,
    revoked_reason: null,
    signature_pub: b64u(sigPub),
    history_pub: b64u(historyPub),
    cert:
      signer === null
        ? null
        : { issued_at: 1_000, identity_seq: 1, sig: b64u(signWith(seed(signer), bytes)) },
  }
}

const AEK = { alice: 1, bob: 2 } as const
const COMPLIANCE = 9

const aliceLaptop = deviceOf('d', 'alice', 1, AEK.alice)
const alicePhone = deviceOf('d', 'alice', 2, null, 'pending')
const bobLaptop = deviceOf('d', 'bob', 3, AEK.bob)
const bobNew = deviceOf('d', 'bob', 4, null, 'pending')
const carolLaptop = deviceOf('d', 'carol', 5, null)
const compliance = deviceOf('c', '-', 6, COMPLIANCE)
const bobRevoked = deviceOf('d', 'bob', 7, AEK.bob, 'revoked')

const dirOf = (
  username: keyof typeof AEK,
  devices: Device[],
  approvedOnly: boolean
): Directory => ({
  identity_pub: pub(AEK[username]),
  identity_seq: 1,
  rotations: [],
  devices,
  account: {
    approved_only: approvedOnly,
    at: 5,
    sig: b64u(signWith(seed(AEK[username]), accountBytes(username, approvedOnly, 5))),
  },
})

const directories = (bobApprovedOnly: boolean): Record<string, Directory> => ({
  alice: dirOf('alice', [aliceLaptop, alicePhone], false),
  bob: dirOf('bob', [bobLaptop, bobNew, bobRevoked], bobApprovedOnly),
  '-': {
    identity_pub: null,
    identity_seq: null,
    account: null,
    rotations: [],
    devices: [compliance],
  },
})

const leafOf = (d: Device, kind: Kind = 'd'): PolicyLeaf => ({
  leaf: null,
  kind,
  username: d.username,
  device: d.id,
  signaturePub: d.signature_pub,
})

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

interface Trust {
  aek: Record<string, string>
  acked: string[]
  approved_only: string[]
}

interface Scenario {
  name: string
  directories: 'plain' | 'bob_approved_only'
  group: RChatGroupFields
  dm: string[] | null
  server_public_now: boolean
  trust: Trust
  leaves: PolicyLeaf[]
}

const NO_TRUST: Trust = { aek: {}, acked: [], approved_only: [] }
const DM = ['alice', 'bob']
const SERVER = group({ audience: 2 })
const guest: PolicyLeaf = { leaf: 3, kind: 'g', username: '-', device: id(8), signaturePub: 'k' }

const scenario = (
  name: string,
  leaves: PolicyLeaf[],
  o: Partial<Omit<Scenario, 'name' | 'leaves'>> = {}
): Scenario => ({
  name,
  directories: 'plain',
  group: group(),
  dm: DM,
  server_public_now: false,
  trust: NO_TRUST,
  leaves,
  ...o,
})

const SCENARIOS: Scenario[] = [
  scenario('approved devices of the participants', [leafOf(aliceLaptop), leafOf(bobLaptop)]),
  scenario('a changed key', [{ ...leafOf(bobLaptop), changedKey: true }]),
  scenario('an identity naming nobody', [{ ...leafOf(bobLaptop), username: '-' }]),
  scenario('an uppercase name', [{ ...leafOf(bobLaptop), username: 'Bob' }]),
  scenario('a guest in a DM', [guest]),
  scenario('a guest in a public server not public now', [guest], {
    dm: null,
    group: group({ audience: 2, public: true }),
  }),
  scenario('a guest in a public server', [guest], {
    dm: null,
    group: group({ audience: 2, public: true }),
    server_public_now: true,
  }),
  scenario('compliance without the flag', [leafOf(compliance, 'c')]),
  scenario('compliance under its key', [leafOf(compliance, 'c')], {
    group: group({ compliance: true, complianceKey: pub(COMPLIANCE) }),
  }),
  scenario('compliance under another key', [leafOf(compliance, 'c')], {
    group: group({ compliance: true, complianceKey: pub(COMPLIANCE + 1) }),
  }),
  scenario('someone outside the DM', [leafOf(carolLaptop)]),
  scenario("a peer's unapproved device", [leafOf(bobNew)]),
  scenario("a peer's acknowledged device", [leafOf(bobNew)], {
    trust: { ...NO_TRUST, acked: [bobNew.id] },
  }),
  scenario("the account's own unapproved device", [leafOf(aliceLaptop), leafOf(alicePhone)]),
  scenario('a key the device does not sign with', [
    { ...leafOf(bobLaptop), signaturePub: pub(50) },
  ]),
  scenario('unapproved devices in a server', [leafOf(bobNew), leafOf(carolLaptop)], {
    dm: null,
    group: SERVER,
  }),
  scenario('a revoked device', [leafOf(bobRevoked)], { dm: null, group: SERVER }),
  scenario('approved only, unapproved device', [leafOf(bobNew)], {
    directories: 'bob_approved_only',
  }),
  scenario('approved only, approved device', [leafOf(bobLaptop)], {
    directories: 'bob_approved_only',
  }),
  scenario('approved only as trusted', [leafOf(bobNew)], {
    trust: { ...NO_TRUST, approved_only: ['bob'] },
  }),
  scenario('a stored key wins over the directory', [leafOf(bobLaptop)], {
    trust: { ...NO_TRUST, aek: { bob: pub(33) } },
  }),
  scenario('this device itself', [leafOf(aliceLaptop), { ...leafOf(aliceLaptop), leaf: 0 }]),
  scenario('a leaf naming this device with another key', [
    leafOf(bobLaptop),
    { ...leafOf(aliceLaptop), signaturePub: pub(51) },
  ]),
]

const policy = async () => {
  const sets = { plain: directories(false), bob_approved_only: directories(true) }
  const cases = []
  for (const s of SCENARIOS) {
    const dirs = sets[s.directories]
    const verdict = await checkLeaves(s.leaves, {
      group: s.group,
      ...(s.dm ? { dmParticipants: s.dm } : {}),
      serverPublicNow: s.server_public_now,
      directory: async username => dirs[username] ?? null,
      trust: {
        aek: username => s.trust.aek[username],
        acked: device => s.trust.acked.includes(device),
        approvedOnly: username => s.trust.approved_only.includes(username),
      },
      self: 'alice',
      selfDevice: aliceLaptop.id,
      selfKey: aliceLaptop.signature_pub,
    })
    cases.push({
      name: s.name,
      directories: s.directories,
      group: hex(encodeRChatGroup(s.group)),
      dm: s.dm,
      server_public_now: s.server_public_now,
      trust: s.trust,
      self: 'alice',
      self_device: aliceLaptop.id,
      self_key: aliceLaptop.signature_pub,
      leaves: s.leaves.map(l => ({
        leaf: l.leaf,
        kind: l.kind,
        username: l.username,
        device: l.device,
        signature_pub: l.signaturePub,
        changed_key: l.changedKey ?? false,
      })),
      verdict: verdict.ok
        ? {
            ok: true,
            dm_unapproved: verdict.holds.dmUnapproved,
            own_unapproved: verdict.holds.ownUnapproved.map(l => l.device),
            server_unapproved: verdict.holds.serverUnapproved,
          }
        : { ok: false, rule: verdict.rule },
    })
  }
  return { v: 1, directories: sets, cases }
}

const rotation = (
  username: string,
  from: number,
  to: number,
  seq: number,
  by: string,
  signed: boolean
): RotationRecord => ({
  seq,
  old_pub: pub(from),
  new_pub: pub(to),
  sig: signed
    ? b64u(
        signWith(
          seed(from),
          rotateBytes(username, signaturePubOf(seed(from)), signaturePubOf(seed(to)), seq)
        )
      )
    : null,
  device_id: by,
  at: 1_750_000_000 + seq,
})

const alarms = () => {
  const by = deviceOf('d', 'alice', 11, AEK.alice)
  const plain = (o: Partial<Directory>): Directory => ({
    identity_pub: null,
    identity_seq: null,
    account: null,
    devices: [],
    rotations: [],
    ...o,
  })
  const two = rotation('alice', 1, 12, 2, by.id, true)
  const three = rotation('alice', 12, 13, 3, by.id, true)
  const flipped = (r: RotationRecord): RotationRecord => {
    const sig = r.sig!
    return { ...r, sig: (sig[0] === 'A' ? 'B' : 'A') + sig.slice(1) }
  }
  const held = { pub: pub(1), seq: 1 }
  const cases: { name: string; held: typeof held | null; highest: number; dir: Directory }[] = [
    {
      name: 'the key held',
      held,
      highest: 1,
      dir: plain({ identity_pub: pub(1), identity_seq: 1 }),
    },
    {
      name: 'a signed rotation by an approved device',
      held,
      highest: 1,
      dir: plain({ identity_pub: pub(12), identity_seq: 2, devices: [by], rotations: [two] }),
    },
    {
      name: 'two signed rotations',
      held,
      highest: 1,
      dir: plain({
        identity_pub: pub(13),
        identity_seq: 3,
        devices: [by],
        rotations: [three, two],
      }),
    },
    {
      name: 'an unsigned rotation',
      held,
      highest: 1,
      dir: plain({
        identity_pub: pub(12),
        identity_seq: 2,
        devices: [by],
        rotations: [{ ...two, sig: null }],
      }),
    },
    {
      name: 'a forged rotation',
      held,
      highest: 1,
      dir: plain({
        identity_pub: pub(12),
        identity_seq: 2,
        devices: [by],
        rotations: [flipped(two)],
      }),
    },
    {
      name: 'a rotation by a stranger',
      held,
      highest: 1,
      dir: plain({ identity_pub: pub(12), identity_seq: 2, rotations: [two] }),
    },
    {
      name: 'a lower sequence than seen',
      held,
      highest: 3,
      dir: plain({ identity_pub: pub(1), identity_seq: 1 }),
    },
    {
      name: 'another key at the same sequence',
      held,
      highest: 1,
      dir: plain({ identity_pub: pub(14), identity_seq: 1, devices: [by], rotations: [two] }),
    },
    {
      name: 'no key held',
      held: null,
      highest: 0,
      dir: plain({ identity_pub: pub(12), identity_seq: 2 }),
    },
  ]
  return cases.map(c => ({ ...c, alarm: ownKeyAlarm('alice', c.held, c.highest, c.dir) }))
}

const qrs = () => {
  const q = {
    username: 'alice',
    deviceId: 'ab'.repeat(16),
    keys: keysHash(pub(21), kem(22))!,
    code: 'c'.repeat(22),
  }
  const text = approveQr(q)
  const texts = [
    text,
    ` ${text}\n`,
    text.replace('rchat-approve:2', 'rchat-approve:1'),
    text.replace('alice', 'Alice'),
    text.replace('alice', 'al:ice'),
    text.replace(q.deviceId, q.deviceId.toUpperCase()),
    `${text}:x`,
    text.replace('c'.repeat(22), 'c'.repeat(21)),
    text.replace(q.keys, `${q.keys.slice(0, 42)}+`),
  ]
  return texts.map(t => {
    const p = parseApproveQr(t)
    return {
      text: t,
      parsed: p && { username: p.username, device_id: p.deviceId, keys: p.keys, code: p.code },
    }
  })
}

const member = (
  index: number,
  kind: Kind,
  username: string,
  n: number,
  key: number
): MemberLeaf => ({
  index,
  kind,
  username,
  device_id: id(n),
  signature_pub: hex(new Uint8Array(32).fill(key)),
})

const leafMaps = () => {
  const one = [member(0, 'd', 'alice', 1, 1), member(1, 'g', '-', 2, 2), member(2, 'c', '-', 3, 3)]
  const first = nextLeafMap([], one, 0)
  const two = [
    member(0, 'd', 'alice', 4, 4),
    member(2, 'c', '-', 3, 3),
    member(3, 'd', 'bob', 5, 5),
  ]
  const second = nextLeafMap(first, two, 3)
  const third = nextLeafMap(second, [member(3, 'd', 'bob', 5, 6)], 9)
  return [
    { prev: [], leaves: one, epoch: 0, next: first },
    { prev: first, leaves: two, epoch: 3, next: second },
    { prev: second, leaves: [member(3, 'd', 'bob', 5, 6)], epoch: 9, next: third },
  ]
}

const changed = () => {
  const before = [member(0, 'd', 'alice', 1, 1), member(1, 'd', 'bob', 2, 2)]
  const staged = (o: Partial<StagedCommit>): StagedCommit => ({
    epoch: 4,
    added: [],
    updated: [],
    removed: [],
    committer: 0,
    path: true,
    by_value: [],
    refs: [],
    removes_by_value: [],
    ...o,
  })
  const holder = (m: MemberLeaf) => ({
    kind: m.kind,
    username: m.username,
    device_id: m.device_id,
    signature_pub: m.signature_pub,
  })
  const cases = [
    staged({ added: [holder(member(9, 'd', 'carol', 3, 3))] }),
    staged({ updated: [member(0, 'd', 'alice', 1, 1)] }),
    staged({ updated: [member(1, 'd', 'bob', 2, 7)] }),
    staged({ updated: [member(1, 'd', 'bob', 2, 7)], committer: null }),
    staged({ updated: [member(5, 'd', 'dave', 6, 8)] }),
  ]
  return cases.map(s => ({ staged: s, before, leaves: changedLeaves(s, before) }))
}

const callKeys = () =>
  [
    { root: 1, scope: 'd:7', call: 2, mode: 0, leaf: 1, source: 2, instance: 3 },
    { root: 4, scope: 'c:42', call: 5, mode: 2 ** 31 - 1, leaf: 300, source: 255, instance: 6 },
  ].map(c => {
    const root = new Uint8Array(32).fill(c.root)
    const callId = new Uint8Array(16).fill(c.call)
    const instance = new Uint8Array(4).fill(c.instance)
    const secret = callSecret(root, c.scope as Scope, callId, c.mode)
    return {
      root: hex(root),
      scope: c.scope,
      call_id: hex(callId),
      mode_seq: c.mode,
      leaf: c.leaf,
      source: c.source,
      instance: hex(instance),
      secret: hex(secret),
      key: hex(frameKeyBytes(secret, c.leaf, c.source, instance)),
    }
  })

export const deviceVectors = async () => ({
  v: 1,
  call_keys: callKeys(),
  leaf_map: leafMaps(),
  changed_leaves: changed(),
  keys_hash: [
    { signature_pub: pub(21), history_pub: kem(22), hash: keysHash(pub(21), kem(22)) },
    { signature_pub: pub(23), history_pub: kem(24), hash: keysHash(pub(23), kem(24)) },
    {
      signature_pub: 'not+base64url',
      history_pub: kem(24),
      hash: keysHash('not+base64url', kem(24)),
    },
  ],
  qr: qrs(),
  fingerprint: [pub(21), pub(23), b64u(seed(5)), 'not+base64url'].map(k => ({
    signature_pub: k,
    fingerprint: deviceFingerprint(k),
  })),
  certified: [
    { username: 'bob', device: bobLaptop, aek: pub(AEK.bob) },
    { username: 'bob', device: bobLaptop, aek: pub(AEK.alice) },
    { username: 'alice', device: bobLaptop, aek: pub(AEK.bob) },
    { username: 'bob', device: bobNew, aek: pub(AEK.bob) },
  ].map(c => ({ ...c, certified: certified(c.username, c.device, c.aek) })),
  own_key_alarm: alarms(),
  unapproved: (() => {
    const own = [alicePhone, aliceLaptop]
    const leaves = [alicePhone.id, aliceLaptop.id, alicePhone.id, id(99)]
    return {
      own,
      leaves,
      alarms: unapprovedAlarms(
        leaves.map(device => ({ device })),
        own
      ),
    }
  })(),
})

export const policyVectors = policy

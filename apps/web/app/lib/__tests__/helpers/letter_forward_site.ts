import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import type { Signer } from '../../crypto/load'
import {
  LetterCoreSchema,
  LetterKind,
  LetterObjectSchema,
  SnapshotCoreSchema,
  SnapshotSchema,
  SealSchema,
  SealBodySchema,
} from '../../fed/gen/rchat/fed/v1/letters_pb'
import { b64u, concat, fromB64u, utf8 } from '../../p2p/canonical'
import { objectId, snapshotId, parentProof } from '../../letters/seal_crypto'
import type { ForwardQuote, ForwardSelection } from '../../letters/forward'
import type { CarrierForward, MixedBridge } from '../../letters/mixed_auth'
import { hashBlob } from '../../p2p/hashing'

// A real hybrid issuer for carrier interoperability tests. Its selection is
// held here independently of the request, which contains references only.
export async function forwardingSite(
  bridge: MixedBridge,
  key: Signer,
  kid: string,
  issuer: string,
  now: number
) {
  const file = new File(['the signed document'], 'plan.txt', { type: 'text/plain' })
  const h = await hashBlob(file)
  const quote: ForwardQuote = {
    author: 'source@letters.example',
    source: objectId(utf8('source bytes')),
    ts: now - 2,
    subject: 'First plan',
    body: 'Use the side entrance',
    files: [{ name: file.name, size: file.size, root: h.h }],
  }
  const selection: ForwardSelection = { cid: quote.source, quotes: [quote], includeFiles: true }
  const calls: CarrierForward[] = []
  const downloads: string[] = []
  const author = bridge.author
  const uid = 'writer-registration'
  const seal = (id: string, typ: 'msg' | 'snap') => {
    const body = toBinary(
      SealBodySchema,
      create(SealBodySchema, { id, typ, sub: author, uid, iss: issuer })
    )
    const sig = key.sign(concat(utf8('rchat-letter-seal2\0'), body))
    return toBinary(SealSchema, create(SealSchema, { body, sig, kid }))
  }
  const entries = (addresses: string[]) =>
    addresses.map(a =>
      a.startsWith('p2p~')
        ? { who: { case: 'p2p' as const, value: { blind: a.slice(4) } } }
        : { who: { case: 'acct' as const, value: a } }
    )
  const roots = new Map<string, { wire: string; snapshots: string[] }>()
  bridge.forward = async req => {
    calls.push(req)
    const snap = toBinary(
      SnapshotCoreSchema,
      create(SnapshotCoreSchema, {
        v: 1,
        forwarder: author,
        source: quote.source,
        author: quote.author,
        ts: BigInt(quote.ts),
        subject: quote.subject,
        body: quote.body,
        files: req.files
          ? [{ name: file.name, mime: file.type, size: BigInt(file.size), sha256: fromB64u(h.h) }]
          : [],
      })
    )
    const sid = snapshotId(snap)
    const snapshots = [
      b64u(
        toBinary(
          SnapshotSchema,
          create(SnapshotSchema, { core: snap, id: sid, seal: seal(sid, 'snap') })
        )
      ),
    ]
    const bytes = toBinary(
      LetterCoreSchema,
      create(LetterCoreSchema, {
        v: 1,
        kind: LetterKind.FORWARD,
        author,
        uid,
        ts: BigInt(now),
        subject: req.subject,
        body: req.body,
        salt: fromB64u(req.salt),
        to: entries(req.to),
        cc: entries(req.cc),
        share: [sid],
      })
    )
    const id = objectId(bytes)
    const wire = b64u(
      toBinary(
        LetterObjectSchema,
        create(LetterObjectSchema, { id, core: bytes, seal: seal(id, 'msg') })
      )
    )
    roots.set(id, { wire, snapshots })
    return { id, cid: id, local: [], remote: [], object: wire, snapshots }
  }
  bridge.file = async (cid, id, ord, f) => {
    if (!roots.has(id) || cid !== id || ord !== 0 || f.root !== h.h) throw new Error('No such file')
    downloads.push(id)
    return file
  }
  bridge.submit = async req => {
    const o = fromBinary(LetterObjectSchema, fromB64u(req.object))
    const core = fromBinary(LetterCoreSchema, o.core)
    const root = roots.get(core.parent)
    if (!root) throw new Error('No such parent')
    core.uid = uid
    core.share = [core.parent]
    core.parentProof = parentProof(
      fromBinary(LetterObjectSchema, fromB64u(root.wire)).core,
      author,
      uid
    )
    o.core = toBinary(LetterCoreSchema, core)
    o.id = objectId(o.core)
    o.seal = seal(o.id, 'msg')
    return {
      created: { id: o.id, cid: core.cid, local: [], remote: [] },
      path: [root.wire, b64u(toBinary(LetterObjectSchema, o))],
      snapshots: root.snapshots,
    }
  }
  return { calls, downloads, selection, roots, file, hash: h.h }
}

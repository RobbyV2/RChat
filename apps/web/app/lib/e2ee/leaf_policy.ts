// Who may hold a leaf in an encrypted group, checked before every merge and over the whole tree
// of a Welcome. A device leaf is approved when its account's identity key certifies the key it
// signs with; unapproved ones pass with holds, anything else stops the group.
import { ed25519 } from '@noble/curves/ed25519.js'
import type { Directory } from '../api/gen'
import { unb64u } from './bytes'
import {
  NO_USERNAME,
  accountBytes,
  certBytes,
  identityBytes,
  parseIdentity,
  type Kind,
  type RChatGroupFields,
} from './certs'

export interface PolicyLeaf {
  // The leaf's index; null for a leaf a commit adds, which has none until it merges.
  leaf: number | null
  kind: Kind
  username: string
  device: string
  // base64url
  signaturePub: string
  // The commit changed this leaf's credential or signature key.
  changedKey?: boolean
}

// What this device trusts about other accounts. Without a stored value the directory's is used.
export interface TrustView {
  aek(username: string): string | undefined
  acked(device: string): boolean
  approvedOnly(username: string): boolean
}

export const directoryTrust: TrustView = {
  aek: () => undefined,
  acked: () => false,
  approvedOnly: () => false,
}

export interface PolicyCtx {
  group: RChatGroupFields
  // The DM's participants; absent for a server's group.
  dmParticipants?: readonly string[]
  // The server's last verified notice says it is public.
  serverPublicNow: boolean
  // An account's directory entry (`-` for the compliance member); null when it has none.
  directory: (username: string) => Promise<Directory | null>
  trust: TrustView
  self: string
  selfDevice: string
}

export interface Holds {
  // Unacknowledged unapproved devices of the DM peer.
  dmUnapproved: string[]
  // Unapproved leaves of this account, other than this device.
  ownUnapproved: PolicyLeaf[]
  serverUnapproved: number
}

export type Rule = 1 | 2 | 4 | 5 | 6 | 7
export type Verdict = { ok: true; holds: Holds } | { ok: false; rule: Rule }

const verify = (sig: string, msg: Uint8Array, key: string) => {
  const s = unb64u(sig)
  const k = unb64u(key)
  if (!s || !k || s.length !== 64 || k.length !== 32) return false
  try {
    return ed25519.verify(s, msg, k)
  } catch {
    return false
  }
}

// The device of `dir` behind the leaf, certified under `key`.
const certified = (dir: Directory, leaf: PolicyLeaf, key: string, live: boolean) => {
  const d = dir.devices.find(x => x.id === leaf.device)
  if (!d || d.signature_pub !== leaf.signaturePub || !d.cert) return false
  if (live && d.state === 'revoked') return false
  const sig = unb64u(d.signature_pub)
  const history = unb64u(d.history_pub)
  if (!sig || !history || sig.length !== 32 || history.length !== 32) return false
  const bytes = certBytes(
    leaf.kind,
    leaf.username,
    leaf.device,
    sig,
    history,
    d.cert.issued_at,
    d.cert.identity_seq
  )
  return verify(d.cert.sig, bytes, key)
}

const aekOf = (dir: Directory | null, username: string, trust: TrustView) =>
  trust.aek(username) ?? dir?.identity_pub ?? null

// The newest account record says only approved devices may read, signed by the account's key.
const approvedOnly = (dir: Directory | null, username: string, aek: string | null) => {
  const rec = dir?.account
  if (!rec?.approved_only || !aek) return false
  return verify(rec.sig, accountBytes(username, true, rec.at), aek)
}

export async function checkLeaves(leaves: readonly PolicyLeaf[], ctx: PolicyCtx): Promise<Verdict> {
  const holds: Holds = { dmUnapproved: [], ownUnapproved: [], serverUnapproved: 0 }
  const dirs = new Map<string, Promise<Directory | null>>()
  const dirOf = (username: string) => {
    let d = dirs.get(username)
    if (!d) dirs.set(username, (d = ctx.directory(username).catch(() => null)))
    return d
  }
  const dm = ctx.dmParticipants !== undefined
  for (const leaf of leaves) {
    if (leaf.changedKey) return { ok: false, rule: 1 }
    const parsed = parseIdentity(
      identityBytes({ kind: leaf.kind, username: leaf.username, deviceId: leaf.device })
    )
    if (!parsed) return { ok: false, rule: 2 }
    if (leaf.kind === 'g') {
      if (dm || !ctx.group.public || !ctx.serverPublicNow) return { ok: false, rule: 4 }
      continue
    }
    if (leaf.kind === 'c') {
      const key = ctx.group.complianceKey
      const dir = ctx.group.compliance && key ? await dirOf(NO_USERNAME) : null
      if (!dir || !certified(dir, leaf, key, false)) return { ok: false, rule: 5 }
      continue
    }
    if (dm && !ctx.dmParticipants?.includes(leaf.username)) return { ok: false, rule: 6 }
    if (leaf.username === ctx.self && leaf.device === ctx.selfDevice) continue
    const dir = await dirOf(leaf.username)
    const aek = aekOf(dir, leaf.username, ctx.trust)
    if (dir && aek && certified(dir, leaf, aek, true)) continue
    if (ctx.trust.approvedOnly(leaf.username) || approvedOnly(dir, leaf.username, aek))
      return { ok: false, rule: 7 }
    if (leaf.username === ctx.self) holds.ownUnapproved.push(leaf)
    else if (!dm) holds.serverUnapproved += 1
    else if (!ctx.trust.acked(leaf.device)) holds.dmUnapproved.push(leaf.device)
  }
  return { ok: true, holds }
}

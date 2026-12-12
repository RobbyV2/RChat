import { FORUMS_ENABLED } from '../../forum/rules'
import { Evidence } from './evidence'
import {
  EVERYONE,
  INVITE,
  introduces,
  isFixedT,
  ownersOf,
  permsQ,
  poster,
  rkey,
  type AclEv,
  type Ctx,
  type Rec,
} from './rules'

// The index of a causally closed set of admitted ACL events: topological numbering,
// strict-ancestor bitsets built from `ap`, and one event list per fact key.

export const pushM = <K, V>(m: Map<K, V[]>, k: K, v: V) => {
  const a = m.get(k)
  if (a) a.push(v)
  else m.set(k, [v])
}
export const addS = <K, V>(m: Map<K, Set<V>>, k: K, v: V) => {
  const a = m.get(k)
  if (a) a.add(v)
  else m.set(k, new Set([v]))
}
export const EMPTY: readonly number[] = []

// The writes of one bit of one role (setters and clears) in index order, with their chains.
export interface BitW {
  w: number[]
  cov: boolean[]
  ch?: WChains
}

// A register's writes as causal chains: per (author, device), split by the chain cover;
// `of` gives each write's chain. Extended as the writes grow.
export interface WChains {
  k: number
  runs: number[][]
  byKey: Map<string, number[][]>
  id: Map<number[], number>
  of: Map<number, number>
}

export const popcount = (w: number) => {
  w = w - ((w >>> 1) & 0x55555555)
  w = (w & 0x33333333) + ((w >>> 2) & 0x33333333)
  return (((w + (w >>> 4)) & 0x0f0f0f0f) * 0x01010101) >>> 24
}

// Adds x (indexed after every event of `runs`) to a chain cover: the last of the latest 8 chains
// whose tip is in B(x), else a new chain.
export function chainCover(ix: Ix, x: number, runs: number[][]): number[][] {
  for (let q = runs.length - 1; q >= 0 && q >= runs.length - 8; q--) {
    const run = runs[q]
    if (ix.has(x, run[run.length - 1])) {
      run.push(x)
      return runs
    }
  }
  runs.push([x])
  return runs
}

// The first j in [lo, hi) with p(j), for p false then true on [lo, hi).
export function firstTrue(lo: number, hi: number, p: (j: number) => boolean): number {
  while (lo < hi) {
    const m = (lo + hi) >> 1
    if (p(m)) hi = m
    else lo = m + 1
  }
  return lo
}

const newChains = (): WChains => ({
  k: 0,
  runs: [],
  byKey: new Map(),
  id: new Map(),
  of: new Map(),
})

export class Ix {
  n = 0
  ids: string[] = []
  at = new Map<string, number>()
  ev: AclEv[] = []
  rec: Rec[] = []
  // Strict ancestors, by event: every index below word `ancBase[i]` is one, and the words from
  // there up to i are kept in `ancWords` from `ancAt[i]` (a window: what was concurrent with i).
  private ancWords = new Uint32Array(1024)
  private ancUsed = 0
  private ancAt = new Int32Array(64)
  private ancBase = new Int32Array(64)
  kids: number[][] = []
  pa: number[][] = []
  isD: boolean[] = []
  isSelfD: boolean[] = []
  fixed: boolean[] = []
  owners = new Set<string>()
  genesis = -1
  byAuthor = new Map<string, number[]>()
  byDev = new Map<string, number[]>()
  byAD = new Map<string, number[]>()
  adOf = new Map<string, string[]>()
  memEv = new Map<string, number[]>()
  joinEv = new Map<string, number[]>()
  remEv = new Map<string, number[]>()
  banEv = new Map<string, number[]>()
  unbanEv = new Map<string, number[]>()
  timeoutEv = new Map<string, number[]>()
  adminEv = new Map<string, number[]>()
  roleCreate = new Map<string, number>()
  roleDel = new Map<string, number[]>()
  bitW = new Map<string, Map<number, BitW>>()
  posW = new Map<string, number[]>()
  assignEv = new Map<string, number[]>()
  revokeEv = new Map<string, number[]>()
  everHeld = new Map<string, Set<string>>()
  heldBy = new Map<string, Set<string>>()
  codeEv = new Map<string, number>()
  codeRev = new Map<string, number[]>()
  codeAdds = new Map<string, number[]>()
  addEv = new Map<string, number[]>()
  uninvEv = new Map<string, number[]>()
  devRevEv = new Map<string, number[]>()
  rotBy = new Map<string, number[]>()
  introEv = new Map<string, number[]>()
  introBy = new Map<string, number[]>()
  roleNamed = new Map<string, number[]>()
  roleMetaEv = new Map<string, number[]>()
  profileModeEv: number[] = []
  // `profile_reset` writes by the member they name, and the members each author named.
  profileResetEv = new Map<string, number[]>()
  profileResetBy = new Map<string, Set<string>>()
  categoryEv = new Map<string, number[]>()
  chcatEv = new Map<string, number[]>()
  storeEv: number[] = []
  chsepEv = new Map<string, number[]>()
  profileBy = new Map<string, number[]>()
  settingsEv: number[] = []
  aboutEv: number[] = []
  memberListEv: number[] = []
  colorsEv: number[] = []
  featuresEv: number[] = []
  intakeEv = new Map<string, number[]>()
  anncEv = new Map<string, number[]>()
  folEv = new Map<string, number[]>()
  fwrEv = new Map<string, number[]>()
  hookEv = new Map<string, number[]>()
  hookOutEv = new Map<string, number[]>()
  frameEv = new Map<string, number[]>()
  guestModEv = new Map<string, number[]>()
  forumConfigEv = new Map<string, number[]>()
  channelFeaturesEv = new Map<string, number[]>()
  joinModeEv: number[] = []
  joinsEv: number[] = []
  filesEv: number[] = []
  autoStateEv: number[] = []
  visitorsEv: number[] = []
  upgradeEv: number[] = []
  channelEv = new Map<string, number[]>()
  chpermEv = new Map<string, number[]>()
  // The channels that have overwrite events for a subject, and the subjects of a channel's.
  chpermSubj = new Map<string, string[]>()
  chpermOf = new Map<string, string[]>()
  proofEv: number[] = []
  deniesAt = new Map<string, number[]>()
  idOps: number[] = []
  deathMemo = new Map<string, number[]>()
  poolIx: (Int32Array | undefined)[] = []
  // Events with a pool, by poster (owners left out), in index order, and whether each poster's
  // are a chain (then so are the ones inside any causally closed set: a prefix).
  poolBy = new Map<string, number[]>()
  poolChain = new Map<string, boolean>()
  evidence = new Evidence()

  constructor(public cx: Ctx) {}

  // x ∈ B(i)
  has(i: number, x: number): boolean {
    if (x >= i) return false
    const w = (x >>> 5) - this.ancBase[i]
    if (w < 0) return true
    return ((this.ancWords[this.ancAt[i] + w] >>> (x & 31)) & 1) !== 0
  }
  // Words below this one of B(i) are whole.
  ancFloor(i: number): number {
    return this.ancBase[i]
  }
  // Word `w` of B(i) as a bitset over the index.
  ancWord(i: number, w: number): number {
    const k = w - this.ancBase[i]
    if (k < 0) return 0xffffffff | 0
    return k < ((i + 31) >>> 5) - this.ancBase[i] ? this.ancWords[this.ancAt[i] + k] : 0
  }
  // ORs B(i) into `bits` (a bitset over the index).
  orAnc(bits: Uint32Array, i: number) {
    const base = this.ancBase[i]
    const end = (i + 31) >>> 5
    bits.fill(0xffffffff, 0, Math.min(base, bits.length))
    const at = this.ancAt[i] - base
    for (let w = base; w < end; w++) bits[w] |= this.ancWords[at + w]
  }
  // Whether B(i) holds an index set in `bits`.
  meetsAnc(i: number, bits: Uint32Array): boolean {
    const base = this.ancBase[i]
    const end = (i + 31) >>> 5
    for (let w = 0; w < base; w++) if (bits[w]) return true
    const at = this.ancAt[i] - base
    for (let w = base; w < end; w++) if (this.ancWords[at + w] & bits[w]) return true
    return false
  }
  // Bytes the ancestor sets take.
  ancBytes() {
    return this.ancUsed * 4 + this.n * 8
  }
  // B(i) of a new event i from its parents: the prefix every parent has in full, then the words
  // above it, trimmed of whole words of ancestors at the bottom.
  private putAnc(i: number, pa: readonly number[]) {
    const end = (i + 31) >>> 5
    let base = 0
    for (const p of pa) base = Math.max(base, this.ancBase[p])
    const tmp = new Uint32Array(end - base)
    for (const p of pa) {
      const pb = this.ancBase[p]
      const pend = (p + 31) >>> 5
      const at = this.ancAt[p] - pb
      for (let w = base; w < pend; w++) tmp[w - base] |= this.ancWords[at + w]
      if (p >>> 5 >= base) tmp[(p >>> 5) - base] |= 1 << (p & 31)
    }
    let k = 0
    while (k < tmp.length && tmp[k] === 0xffffffff && (base + k + 1) * 32 <= i) k++
    if (this.ancAt.length <= i) {
      const grow = (a: Int32Array) => {
        const b = new Int32Array(a.length * 2)
        b.set(a)
        return b
      }
      this.ancAt = grow(this.ancAt)
      this.ancBase = grow(this.ancBase)
    }
    const len = tmp.length - k
    if (this.ancUsed + len > this.ancWords.length) {
      const b = new Uint32Array(Math.max(this.ancWords.length * 2, this.ancUsed + len))
      b.set(this.ancWords.subarray(0, this.ancUsed))
      this.ancWords = b
    }
    this.ancWords.set(tmp.subarray(k), this.ancUsed)
    this.ancAt[i] = this.ancUsed
    this.ancBase[i] = base + k
    this.ancUsed += len
  }
  // x ∈ B(y)
  before(x: number, y: number) {
    return this.has(y, x)
  }
  k(i: number) {
    return this.rec[i].k
  }

  // Appends one event whose ACL parents are already indexed.
  add(id: string): number {
    const cx = this.cx
    const i = this.n++
    const e = cx.ev(id)
    const r = cx.rec(id)
    this.ids.push(id)
    this.at.set(id, i)
    this.ev.push(e)
    this.rec.push(r)
    this.kids.push([])
    const pa: number[] = []
    this.pa.push(pa)
    for (const pid of e.ap) {
      const p = this.at.get(pid)
      if (p === undefined) throw new Error(`acl: parent ${pid} of ${id} not indexed`)
      if (pa.includes(p)) continue
      pa.push(p)
      this.kids[p].push(i)
    }
    this.putAnc(i, pa)
    const d = r.cls === 'D'
    this.isD.push(d)
    this.isSelfD.push(d && r.self)
    this.fixed.push(isFixedT(e.t))
    pushM(this.byAuthor, e.a, i)
    pushM(this.byDev, e.dev, i)
    this.evidence.add(i, e, this.byDev.get(e.dev)!, this.ev, this.ids)
    const adk = `${e.a}\u0001${e.dev}`
    if (!this.byAD.has(adk)) pushM(this.adOf, e.a, adk)
    pushM(this.byAD, adk, i)
    if (r.depth >= 0) this.idOps.push(i)
    const c = e.c
    switch (e.t) {
      case 'genesis':
        this.genesis = i
        for (const o of ownersOf(c)) this.owners.add(o)
        pushM(this.memEv, e.a, i)
        this.addBits(EVERYONE, c.everyone_bits ?? 0, i)
        break
      case 'join':
        pushM(this.memEv, e.a, i)
        pushM(this.joinEv, e.a, i)
        break
      case 'kick':
        pushM(this.remEv, c.to, i)
        break
      case 'ban':
        pushM(this.remEv, c.to, i)
        pushM(this.banEv, c.to, i)
        break
      case 'leave':
        pushM(this.remEv, e.a, i)
        break
      case 'unban':
        pushM(this.unbanEv, c.to, i)
        break
      case 'timeout':
        if (typeof c.to === 'string') pushM(this.timeoutEv, c.to, i)
        break
      case 'admin':
        if (typeof c.to === 'string') pushM(this.adminEv, c.to, i)
        break
      case 'role_create':
        this.roleCreate.set(id, i)
        this.addBits(id, c.bits, i)
        pushM(this.posW, id, i)
        break
      case 'role_move':
        pushM(this.posW, c.role, i)
        pushM(this.roleNamed, c.role, i)
        break
      case 'role_bits':
        this.addBits(c.role, c.bit, i)
        pushM(this.roleNamed, c.role, i)
        break
      case 'role_del':
        pushM(this.roleDel, c.role, i)
        pushM(this.roleNamed, c.role, i)
        break
      case 'role_meta':
        if (typeof c.role === 'string') pushM(this.roleMetaEv, c.role, i)
        break
      case 'profile_mode':
        this.profileModeEv.push(i)
        break
      case 'profile_reset':
        if (typeof c.to === 'string') {
          pushM(this.profileResetEv, c.to, i)
          addS(this.profileResetBy, e.a, c.to)
        }
        break
      case 'about':
        this.aboutEv.push(i)
        break
      case 'member_list':
        this.memberListEv.push(i)
        break
      case 'colors':
        this.colorsEv.push(i)
        break
      case 'intake':
        if (typeof c.ch === 'string') pushM(this.intakeEv, c.ch, i)
        break
      case 'fol':
      case 'fwr':
        if (typeof c.id === 'string') pushM(e.t === 'fol' ? this.folEv : this.fwrEv, c.id, i)
        break
      case 'hook':
        if (typeof c.id === 'string') pushM(this.hookEv, c.id, i)
        break
      case 'hook_out':
        if (typeof c.id === 'string') pushM(this.hookOutEv, c.id, i)
        break
      case 'frame':
        if (typeof c.id === 'string') pushM(this.frameEv, c.id, i)
        break
      case 'guest_mod':
        if (typeof c.g === 'string') pushM(this.guestModEv, c.g, i)
        break
      case 'annc':
        if (typeof c.ch === 'string') pushM(this.anncEv, c.ch, i)
        break
      case 'chcfg':
        if (FORUMS_ENABLED && typeof c.ch === 'string' && c.ch.length === 11)
          pushM(this.forumConfigEv, c.ch, i)
        break
      case 'chfeatures':
        if (typeof c.ch === 'string') pushM(this.channelFeaturesEv, c.ch, i)
        break
      case 'features':
        this.featuresEv.push(i)
        break
      case 'join_mode':
        this.joinModeEv.push(i)
        break
      case 'joins':
        this.joinsEv.push(i)
        break
      case 'files':
        this.filesEv.push(i)
        break
      case 'auto_state':
        this.autoStateEv.push(i)
        break
      case 'visitors':
        this.visitorsEv.push(i)
        break
      case 'category':
        if (typeof c.id === 'string') pushM(this.categoryEv, c.id, i)
        break
      case 'chcat':
        if (typeof c.ch === 'string') pushM(this.chcatEv, c.ch, i)
        break
      case 'store':
        this.storeEv.push(i)
        break
      case 'chsep':
        if (typeof c.id === 'string') pushM(this.chsepEv, c.id, i)
        break
      case 'assign':
        pushM(this.assignEv, `${c.to}|${c.role}`, i)
        addS(this.everHeld, c.to, c.role)
        addS(this.heldBy, c.role, c.to)
        pushM(this.roleNamed, c.role, i)
        break
      case 'revoke':
        pushM(this.revokeEv, `${c.to}|${c.role}`, i)
        break
      case 'code':
        this.codeEv.set(id, i)
        break
      case 'code_revoke':
        pushM(this.codeRev, c.code ?? '', i)
        break
      case 'add':
        pushM(this.addEv, c.to, i)
        if (c.code !== undefined) pushM(this.codeAdds, c.code, i)
        break
      case 'uninvite':
        pushM(this.uninvEv, c.to, i)
        break
      case 'device_revoke':
        pushM(this.devRevEv, c.dk, i)
        break
      case 'primary_rotate':
        pushM(this.rotBy, e.a, i)
        break
      case 'profile':
        pushM(this.profileBy, e.a, i)
        break
      case 'settings':
        this.settingsEv.push(i)
        break
      case 'upgrade':
        this.upgradeEv.push(i)
        break
      case 'channel':
        pushM(this.channelEv, c.id ?? '', i)
        break
      case 'chperm':
        if (!this.chpermEv.has(`${c.ch}|${c.subj}`)) {
          pushM(this.chpermSubj, c.subj ?? '', c.ch ?? '')
          pushM(this.chpermOf, c.ch ?? '', c.subj ?? '')
        }
        pushM(this.chpermEv, `${c.ch}|${c.subj}`, i)
        break
      case 'proof':
        this.proofEv.push(i)
        break
    }
    if (r.pool) {
      const p = poster(e)
      const l = this.poolBy.get(p)
      if (this.owners.has(p)) {
        // An owner's pool is never counted.
      } else if (!l) {
        this.poolBy.set(p, [i])
        this.poolChain.set(p, true)
      } else {
        if (this.poolChain.get(p) && !this.has(i, l[l.length - 1])) this.poolChain.set(p, false)
        l.push(i)
      }
    }
    const intro = introduces(e)
    if (intro.length) {
      pushM(this.introBy, e.a, i)
      for (const v of intro) pushM(this.introEv, v, i)
    }
    if (d) pushM(this.deniesAt, rkey(r.k), i)
    if (this.deathMemo.size) this.deathMemo.clear()
    return i
  }

  // Indexes a whole set in a topological order of its `ap` links (Kahn), whatever order `ids`
  // is given in.
  static of(ids: Iterable<string>, cx: Ctx): Ix {
    const ix = new Ix(cx)
    const list = [...ids]
    const inSet = new Set(list)
    const indeg = new Map<string, number>()
    const kidsOf = new Map<string, string[]>()
    for (const id of list) {
      let d = 0
      for (const p of new Set(cx.ev(id).ap))
        if (inSet.has(p)) {
          d++
          pushM(kidsOf, p, id)
        }
      indeg.set(id, d)
    }
    const q: string[] = list.filter(id => indeg.get(id) === 0)
    for (let h = 0; h < q.length; h++) {
      const id = q[h]
      ix.add(id)
      for (const k of kidsOf.get(id) ?? []) {
        const d = indeg.get(k)! - 1
        indeg.set(k, d)
        if (d === 0) q.push(k)
      }
    }
    if (ix.n !== list.length) throw new Error('acl: set is not causally closed')
    return ix
  }

  private addBits(R: string, mask: number, i: number) {
    let m = this.bitW.get(R)
    if (!m) this.bitW.set(R, (m = new Map()))
    for (let b = 1; b > 0 && b <= mask; b <<= 1) {
      if (!(mask & b)) continue
      const l = m.get(b)
      if (l) l.w.push(i)
      else m.set(b, { w: [i], cov: [] })
    }
  }

  // C(ap) as a word bitset over the index, and its size.
  closure(ap: readonly string[]): { bits: Uint32Array; size: number } {
    const bits = new Uint32Array((this.n + 31) >>> 5)
    for (const pid of ap) {
      const p = this.at.get(pid)
      if (p === undefined) throw new Error(`acl: ${pid} not indexed`)
      this.orAnc(bits, p)
      bits[p >>> 5] |= 1 << (p & 31)
    }
    let size = 0
    for (let w = 0; w < bits.length; w++) size += popcount(bits[w])
    return { bits, size }
  }

  // posCov(R)[k]: every position write of R indexed before posW(R)[k] is in its past (extended
  // lazily). A register read from the top stops at the first maximal write with this flag.
  private cov = new Map<string, boolean[]>()
  posCov(R: string): boolean[] {
    let c = this.cov.get(R)
    if (!c) this.cov.set(R, (c = []))
    return this.extendCov(this.posW.get(R) ?? EMPTY, c)
  }
  // The same flags over the writes of one bit of a role.
  bitCov(l: BitW): boolean[] {
    return this.extendCov(l.w, l.cov)
  }
  // The chains of a register's writes `ws`, extended lazily.
  chainsOf(ws: readonly number[], c: WChains): WChains {
    for (; c.k < ws.length; c.k++) {
      const x = ws[c.k]
      const key = `${this.ev[x].a}\u0001${this.ev[x].dev}`
      let mine = c.byKey.get(key)
      if (!mine) c.byKey.set(key, (mine = []))
      const n = mine.length
      chainCover(this, x, mine)
      if (mine.length > n) {
        c.id.set(mine[n], c.runs.length)
        c.runs.push(mine[n])
      }
      const run = mine.length > n ? mine[n] : mine.find(r => r[r.length - 1] === x)!
      c.of.set(x, c.id.get(run)!)
    }
    return c
  }
  bitChains(l: BitW): WChains {
    return this.chainsOf(l.w, (l.ch ??= newChains()))
  }
  private posCh = new Map<string, WChains>()
  posChains(R: string): WChains {
    let c = this.posCh.get(R)
    if (!c) this.posCh.set(R, (c = newChains()))
    return this.chainsOf(this.posW.get(R) ?? EMPTY, c)
  }
  private extendCov(ws: readonly number[], c: boolean[]): boolean[] {
    for (let k = c.length; k < ws.length; k++) {
      if (k === 0) {
        c.push(true)
        continue
      }
      let v = this.has(ws[k], ws[k - 1]) && c[k - 1]
      if (!v) {
        v = true
        for (let j = 0; j < k; j++)
          if (!this.has(ws[k], ws[j])) {
            v = false
            break
          }
      }
      c.push(v)
    }
    return c
  }

  // The events of one (author, device) as chains, extended lazily: on a chain the events in B(d)
  // are a prefix and those with d in their past a suffix.
  private runM = new Map<string, { k: number; runs: number[][] }>()
  runsOf(key: string): number[][] {
    const l = this.byAD.get(key) ?? EMPTY
    let r = this.runM.get(key)
    if (!r) this.runM.set(key, (r = { k: 0, runs: [] }))
    for (; r.k < l.length; r.k++) r.runs = chainCover(this, l[r.k], r.runs)
    return r.runs
  }

  // Events x with the code in B(x) whose admission state lacks the issuer's Mem or Invite (sticky
  // code death).
  deathList(code: string): number[] {
    let l = this.deathMemo.get(code)
    if (l) return l
    l = []
    const c = this.codeEv.get(code)
    if (c !== undefined) {
      const iss = this.ev[c].a
      const seen = new Uint8Array(this.n)
      const st = [c]
      while (st.length) {
        const y = st.pop()!
        for (const z of this.kids[y]) {
          if (seen[z]) continue
          seen[z] = 1
          st.push(z)
          const lf = this.rec[z].local.facts
          if (!lf.mem.has(iss) || !(permsQ(lf, iss) & INVITE)) l.push(z)
        }
      }
      l.sort((a, b) => a - b)
    }
    this.deathMemo.set(code, l)
    return l
  }
}

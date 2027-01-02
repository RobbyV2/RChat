import { keyId } from '../keys'
import { createSelf } from '../node'
import { ready as cryptoReady } from '../../crypto/load'
import { p2pKeySeed, p2pKeyWords } from '../../backup_phrase'
import { saveBackup } from '../backup'
import { claimImportedKey } from '../../client/identity_enrollment'
import { P2pStore } from '../db'
import { webLeaderDeps } from '../leader'
import {
  alreadyImported,
  applyImport,
  Cancelled,
  CHANGED,
  defaultKdf,
  dumpBytes,
  exportP2p,
  exportP2pWithFiles,
  filesSize,
  IMPORTED_HERE,
  importFiles,
  importKind,
  exportUnder,
  parseDump,
  pairingFilesKeyFor,
  passProblem,
  summarize,
  unlockP2p,
  unlockP2pWithFiles,
  writeFiles,
  TransferError,
  type BackupBinding,
  type FilesHead,
  type FilesKey,
  type FilesSource,
  type Dump,
  type ImportKind,
  type Imported,
  type Kdf,
  type KdfWatch,
  type P2pSection,
  type Summary,
} from '../transfer'
import type { IdentityScope, P2pParts } from './scope'
import { time } from '../../platform/time'

export interface Unlocked {
  dump: Dump
  destinationKey: string | null
  summary: Summary
  kind: ImportKind
  // This identity already took this file in: importing changes nothing.
  already: boolean
  // The files that follow the data in the `.rchat` file, and their key.
  files: { blob: FilesSource; key: FilesKey } | null
}

type FromPhrase = { kind: 'phrase'; words: string[]; name: string; destinationKey: null }

// A `.rchat` file's files part: everything after its first line.
export interface FilesPart {
  blob: Blob
  head: FilesHead
}
// ----- Device move -----

export const ELSEWHERE_IMPORT = 'P2P is open in another tab. Use it here first.'
const NO_DATA_TEXT = 'There is no P2P data in this browser.'

export function createMovePart(parts: Pick<P2pParts, 'store' | 'account'>, scope: IdentityScope) {
  const state = parts.store
  const { useP2p, writeOn, readImports, rememberImport } = state

  const errText = (e: unknown) =>
    e instanceof TransferError || e instanceof Error ? e.message : String(e)

  const operationFor = (username: string) => {
    const name = parts.account.dbFor(username)
    const signal = scope.resetSignal()
    const current = () =>
      !signal.aborted &&
      scope.current(username) &&
      useP2p.getState().account === username &&
      parts.account.dbFor(username) === name
    const check = () => {
      if (!current()) throw new Cancelled()
    }
    return { name, current, check, signal }
  }

  const signedIn = () => {
    const username = useP2p.getState().account
    if (!username || !scope.current(username)) throw new Error('Sign in first')
    return username
  }

  // The database of this account, for a moment: the running node's, or opened just for this.
  // `missing` answers when there is none.
  const withDb = async <T>(
    fn: (s: P2pStore) => Promise<T>,
    op = operationFor(signedIn()),
    missing: () => T = () => {
      throw new Error(NO_DATA_TEXT)
    }
  ): Promise<T> => {
    op.check()
    const live = state.store ?? state.reader?.store
    const borrowed = live && !live.closed
    const s = borrowed ? live : await P2pStore.open(op.name)
    if (!s) return missing()
    try {
      op.check()
      const result = await fn(s)
      op.check()
      return result
    } finally {
      if (!borrowed) s.close()
    }
  }

  // Without `databases()`, opening without a version and aborting the upgrade of a database that
  // didn't exist leaves nothing behind.
  const probeDb = (name: string) =>
    new Promise<boolean>(resolve => {
      const req = indexedDB.open(name)
      req.onupgradeneeded = () => {
        if (req.transaction) req.transaction.abort()
        resolve(false)
      }
      req.onsuccess = () => {
        req.result.close()
        resolve(true)
      }
      req.onerror = () => resolve(false)
    })

  const hasDb = async (name: string) => {
    try {
      const list = await indexedDB.databases?.()
      return list ? list.some(d => d.name === name) : await probeDb(name)
    } catch {
      return true
    }
  }

  type Operation = ReturnType<typeof operationFor>

  // Marks the identity exported: sending pauses here until the person resumes.
  const markMoving = async (op: Operation) => {
    const at = time().now()
    const n = state.node
    if (n && !n.moved) await n.markExported(at)
    else
      await withDb(s =>
        s.updateSelf(cur => (cur && !cur.moved ? { ...cur, moving: { at }, exported: at } : null))
      )
    op.check()
    useP2p.setState({ movingAt: at })
  }

  // What importing `dump` here would do, against the identity this browser holds.
  const placed = async (
    username: string,
    op: Operation,
    dump: Dump,
    files: Unlocked['files']
  ): Promise<Unlocked> => {
    const st = useP2p.getState()
    let kind: ImportKind = 'new'
    let already = false
    let destinationKey: string | null = null
    if (st.ik !== null || (await hasDb(op.name))) {
      const local = await withDb(
        s => s.self(),
        op,
        () => undefined
      )
      destinationKey = local ? keyId(local.ik.pk) : null
      kind = importKind(local, dump)
      already = alreadyImported(local, dump)
    }
    op.check()
    if (kind !== 'merge' && readImports(username).includes(dump.id))
      throw new TransferError(IMPORTED_HERE)
    return { dump, destinationKey, summary: summarize(dump), kind, already, files }
  }

  const p2pTransfer = {
    // Bytes of the complete files here, for the export option.
    async filesSize() {
      return (await withDb(s => filesSize(s.db)).catch(() => 0)) ?? 0
    },

    // Whether there is an identity here to export (one that moved away has no keys left).
    available: () => useP2p.getState().ik !== null && useP2p.getState().movedAt === null,

    async keyPhrase(ik: string) {
      return withDb(async s => {
        const self = await s.self()
        if (!self || self.moved || keyId(self.ik.pk) !== ik) throw new TransferError(CHANGED)
        return p2pKeyWords(self.ik.sk)
      })
    },

    async backup(ik: string, latest: number, pass: string, history: boolean, signal: AbortSignal) {
      const username = signedIn()
      const op = operationFor(username)
      const limits = state.identityLimits(username).transfer
      const problem = passProblem(pass, pass, limits)
      if (problem) throw new TransferError(problem)
      if (useP2p.getState().ik !== ik) throw new TransferError(CHANGED)
      return saveBackup(
        scope.owner,
        ik,
        latest,
        pass,
        defaultKdf(limits),
        () =>
          withDb(
            s => dumpBytes(s.db, time().now(), { expectedKey: ik, contactsOnly: !history }),
            op
          ),
        AbortSignal.any([signal, op.signal, scope.owner.lifetime.sessionMark()])
      )
    },

    // Sending pauses here afterwards, until the user resumes. With `files`, also the key to write
    // the files into the `.rchat` file with (`writeFiles`).
    async exportSection(
      pass: string,
      kdf?: Kdf,
      files = false,
      watch?: KdfWatch
    ): Promise<{ section: P2pSection; files: FilesKey | null }> {
      const username = signedIn()
      const op = operationFor(username)
      const k = kdf ?? defaultKdf(state.identityLimits(username).transfer)
      const out = await withDb(async s =>
        files
          ? exportP2pWithFiles(s.db, pass, k, time().now(), watch)
          : { section: await exportP2p(s.db, pass, k, time().now(), watch), files: null }
      )
      op.check()
      if (watch?.signal?.aborted) throw new Cancelled()
      await markMoving(op)
      return out
    },

    // The same for a paired device: the dump's bytes as they are (the pair's channel seals
    // them) and, with `files`, the key for the files under the pair's `raw` bytes. Sending
    // pauses here afterwards, as after a file export.
    async exportForMove(
      raw: Uint8Array,
      files = false
    ): Promise<{ dump: Uint8Array; id: string; files: FilesKey | null }> {
      const op = operationFor(signedIn())
      const out = await withDb(s => exportUnder(s.db, { from: 'pairing', raw }, files))
      op.check()
      if (out.from !== 'pairing') throw new TransferError('No P2P identity here')
      await markMoving(op)
      return { dump: out.dump, id: out.id, files: out.files }
    },

    // Reads the files a paired device streams after an identity's data into this identity's
    // store, block by block. `raw` is the pair's bytes for their key.
    async takeFiles(
      stream: FilesSource,
      head: FilesHead,
      raw: Uint8Array,
      progress?: (done: number) => void
    ) {
      const username = signedIn()
      const key = await pairingFilesKeyFor(raw, head)
      return withDb(s =>
        importFiles(s.db, stream, key, progress, state.identityLimits(username).transfer)
      )
    },

    // Reads a dump a paired device sent; nothing is written. `part` is the files stream that
    // follows it, with its header and the pair's bytes for its key.
    async unlockDump(
      bytes: Uint8Array,
      part?: { stream: FilesSource; head: FilesHead; raw: Uint8Array } | null
    ): Promise<Unlocked> {
      const username = signedIn()
      const op = operationFor(username)
      const dump = await parseDump(bytes, state.identityLimits(username))
      if (part && part.head.id !== dump.id) throw new TransferError('The files are of other data')
      const files = part
        ? { blob: part.stream, key: await pairingFilesKeyFor(part.raw, part.head) }
        : null
      op.check()
      return placed(username, op, dump, files)
    },

    // Streams the files after the config text, block by block.
    async writeFiles(
      fk: FilesKey,
      write: (part: Uint8Array) => Promise<void>,
      progress?: (done: number, total: number) => void
    ) {
      await withDb(s => writeFiles(s.db, fk, write, progress))
    },

    // Decrypts and reads the file's P2P data; nothing is written.
    async unlock(
      section: P2pSection,
      pass: string,
      part?: FilesPart | null,
      watch?: KdfWatch,
      backup?: BackupBinding
    ): Promise<Unlocked> {
      const username = signedIn()
      const op = operationFor(username)
      let dump: Dump
      let files: Unlocked['files'] = null
      const lim = state.identityLimits(username)
      if (part) {
        const got = await unlockP2pWithFiles(section, pass, part.head, lim, watch)
        dump = got.dump
        files = { blob: part.blob, key: got.files }
      } else dump = await unlockP2p(section, pass, lim, watch, backup)
      op.check()
      return placed(username, op, dump, files)
    },

    // Runs in the tab that holds the account's P2P lock: the node stops, the import writes in one
    // transaction, and the node starts again on what is stored. Another tab running P2P keeps it.
    // The files that came with it are read in afterwards, block by block (`progress` gets bytes).
    async apply(
      u: Unlocked | FromPhrase,
      progress?: (done: number) => void
    ): Promise<{ ok: true; res: Imported } | { ok: false; error: string }> {
      if (u.destinationKey === undefined) return { ok: false, error: CHANGED }
      if (u.kind === 'phrase' && (u.destinationKey !== null || useP2p.getState().enabled))
        return { ok: false, error: CHANGED }
      const username = useP2p.getState().account
      if (!username || !scope.current(username)) return { ok: false, error: 'Sign in first' }
      if (useP2p.getState().elsewhere) return { ok: false, error: ELSEWHERE_IMPORT }
      const op = operationFor(username)
      const job = async () => {
        op.check()
        const s = await P2pStore.create(op.name)
        const close = () => s.close()
        let seed: Uint8Array | undefined
        try {
          op.check()
          const lim = state.identityLimits(username)
          const readDestination = async () => {
            const self = await s.self()
            return self ? keyId(self.ik.pk) : null
          }
          const managed = scope.owner.identities.get(scope.localId)?.useP2p === useP2p
          if (u.kind === 'phrase') {
            if (!managed) throw new TransferError(CHANGED)
            await cryptoReady()
            op.check()
            seed = p2pKeySeed(u.words)
          }
          const self =
            u.kind === 'phrase' ? createSelf(u.name, time().now(), undefined, seed) : u.dump.self
          const claim = managed
            ? await claimImportedKey(scope.owner, scope.localId, keyId(self.ik.pk), {
                expected: u.destinationKey,
                readDestination,
              })
            : null
          let res: Imported
          try {
            const check = () => {
              op.check()
              claim?.check()
            }
            check()
            if (u.kind === 'phrase') {
              await s.updateSelf(current => {
                check()
                if (current) throw new TransferError(CHANGED)
                return self
              })
              res = { kind: 'new', contacts: 0, rooms: 0, events: 0, skipped: 0 }
            } else {
              res = await applyImport(s.db, u.dump, u.kind, {
                destinationKey: u.destinationKey,
                lim,
                signal: op.signal,
                check,
              })
            }
          } catch (error) {
            await claim?.rollback()
            throw error
          }
          await claim?.commit()
          op.check()
          op.signal.addEventListener('abort', close)
          if (u.kind !== 'phrase') {
            rememberImport(username, u.dump.id)
            if (u.files)
              res.files = await importFiles(s.db, u.files.blob, u.files.key, progress, lim.transfer)
          }
          op.check()
          return res
        } finally {
          seed?.fill(0)
          op.signal.removeEventListener('abort', close)
          s.close()
        }
      }
      try {
        navigator.storage?.persist?.().catch(() => {})
      } catch {
        // Best effort.
      }
      const l = state.leader
      if (l && l.state === 'leading') {
        parts.account.stopNode()
        let out: { ok: true; res: Imported } | { ok: false; error: string }
        try {
          out = { ok: true, res: await job() }
        } catch (e) {
          out = { ok: false, error: errText(e) }
        }
        if (op.current() && state.leader === l)
          await parts.account.boot(
            username,
            { create: null },
            l,
            () => op.current() && state.leader === l && l.state === 'leading'
          )
        return out
      }
      if (l) return { ok: false, error: ELSEWHERE_IMPORT }
      // P2P is off in this browser: hold the lock just for the import, then start as usual.
      const locks = (scope.options.leaderDeps ?? webLeaderDeps)().locks
      let out: { ok: true; res: Imported } | { ok: false; error: string } = {
        ok: false,
        error: ELSEWHERE_IMPORT,
      }
      const run1 = async () => {
        try {
          out = { ok: true, res: await job() }
        } catch (e) {
          out = { ok: false, error: errText(e) }
        }
      }
      if (locks)
        await locks.request(op.name, { ifAvailable: true }, lock =>
          lock ? run1() : Promise.resolve()
        )
      else await run1()
      if (out.ok && op.current()) {
        writeOn(username, true)
        useP2p.setState({ enabled: true })
        parts.account.run(username, null)
      }
      return out
    },
  }
  return { ELSEWHERE_IMPORT, p2pTransfer }
}

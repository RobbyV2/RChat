import { backupConflict } from '../api_errors'
import type { BackupEntry } from '../api/gen'
import { byteLimit } from '../api/read_start'
import { ask, asked, ops, sendTo } from '../asks'
import { identityOwner } from '../client/identity_enrollment'
import type { AccountSession } from '../client/session'
import { anything, jsonOr } from '../schema'
import type { RChatState } from '../store_types'
import { bytesOf } from './canonical'
import { cleanP2pSection } from './section'
import { sealBackup, type BackupBinding, type Kdf } from './transfer'

export const offersBackups = (s: Pick<RChatState, 'settings' | 'instance'>) =>
  s.settings.p2p && s.instance?.features?.p2p_backup === true

const invalid = () => Error('This P2P backup could not be read.')
const valid = (entry: BackupEntry) =>
  entry.ik.length === 43 && bytesOf(entry.ik, 32) && entry.version > 0 && entry.size > 0

export const listBackups = (signal: AbortSignal) =>
  asked(ask.call(ops.list_backups, { signal }), entries => {
    if (entries.length > 8 || !entries.every(valid)) throw invalid()
    return entries
  })

function destination(account: AccountSession, ik: string) {
  const owner = identityOwner(account)
  const site = account.store.getState().instance?.id
  return (version: number): BackupBinding => {
    const state = account.store.getState()
    if (!site || !owner.current() || site !== state.instance?.id || !offersBackups(state))
      throw Error('The P2P backup account changed.')
    return { site, username: owner.username, ik, version }
  }
}

export async function saveBackup(
  account: AccountSession,
  ik: string,
  latest: number,
  pass: string,
  kdf: Kdf,
  snapshot: () => Promise<Uint8Array>,
  signal: AbortSignal
) {
  const bind = destination(account, ik)
  const check = (version: number) => {
    signal.throwIfAborted()
    const binding = bind(version)
    if (!account.store.getState().settings.p2p_backup) throw Error('P2P backup uploads are off.')
    return binding
  }
  check(latest + 1)
  const bytes = await snapshot()
  const put = async (version: number) => {
    const section = await sealBackup(bytes, pass, kdf, check(version), signal)
    const body = new Blob([JSON.stringify(section)], { type: 'application/octet-stream' })
    check(version)
    const max = account.store.getState().instance?.limits.p2p_backup_bytes
    if (max && body.size > max) throw Error('This backup is larger than the site allows.')
    const entry = await sendTo(
      account,
      ask.call(ops.put_backup, { path: { ik }, query: { version }, body, signal })
    )
    check(version)
    if (entry.ik !== ik || entry.version !== version || entry.size !== body.size) throw invalid()
    return entry
  }
  try {
    return await put(latest + 1)
  } catch (e) {
    // The site remembers the last version even after every copy was deleted.
    const n = backupConflict(e)
    if (latest !== 0 || n <= 0 || !Number.isSafeInteger(n + 1)) throw e
    return await put(n + 1)
  } finally {
    bytes.fill(0)
  }
}

export async function downloadBackup(
  account: AccountSession,
  entry: BackupEntry,
  signal: AbortSignal
) {
  const { ik, version, size } = entry
  const bind = destination(account, ik)
  bind(version)
  if (!valid(entry) || size > 512 * 1024 * 1024) throw invalid()
  const answer = await sendTo(account, ask.call(ops.get_version, { path: { ik, version }, signal }))
  if (!answer.body || answer.headers.get('X-Backup-Version') !== String(version)) throw invalid()
  const bytes = await new Response(answer.body.pipeThrough(byteLimit(size, invalid))).arrayBuffer()
  if (bytes.byteLength !== size) throw invalid()
  const section = jsonOr(new TextDecoder().decode(bytes), anything.map(cleanP2pSection), null)
  if (!section) throw invalid()
  return { section, files: null, backup: bind(version) }
}

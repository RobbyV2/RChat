import 'fake-indexeddb/auto'
import { expect, test } from 'bun:test'
import { responseError } from '../api'
import { ops, sendTo } from '../asks'
import { listBackups, downloadBackup, offersBackups, saveBackup } from '../p2p/backup'
import { b64u } from '../p2p/canonical'
import { LOCAL } from '../p2p/limits'
import { kdfBounds, open, WRONG_PASS, type Kdf } from '../p2p/transfer'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

const ik = b64u(new Uint8Array(32).fill(7))
const entry = { ik, version: 3, size: 17, updated_at: 100 }
const kdf: Kdf = { alg: 'argon2id', ...kdfBounds(LOCAL.transfer).min }
const pass = 'keep this private'

function accountWithBackups(upload: boolean) {
  const account = testAccount('alex', 'https://backup.test')
  account.store.setState(s => ({
    settings: { ...s.settings, p2p: true, p2p_backup: upload },
    instance: { id: 'site', features: { p2p_backup: true }, limits: {} } as never,
  }))
  return account
}

test('disabling uploads keeps backups readable and never opens local data to upload', async () => {
  const account = accountWithBackups(false)
  const signal = account.lifetime.sessionMark()
  const s = account.store.getState()
  expect(offersBackups(s)).toBe(true)
  expect(offersBackups({ ...s, instance: null })).toBe(false)
  expect(offersBackups({ ...s, settings: { ...s.settings, p2p: false } })).toBe(false)
  answerOp(account.api, ops.list_backups, () => [entry])
  expect(await sendTo(account, listBackups(signal))).toEqual([entry])
  await expect(
    saveBackup(
      account,
      ik,
      3,
      pass,
      kdf,
      async () => {
        throw Error('opened local data')
      },
      signal
    )
  ).rejects.toThrow('uploads are off')
  answerOp(account.api, ops.list_backups, () => [{ ...entry, ik: 'not a key' }])
  await expect(sendTo(account, listBackups(signal))).rejects.toThrow('could not be read')
})

test('download pins the exact version and bounds the body before opening it', async () => {
  const account = accountWithBackups(false)
  const signal = account.lifetime.sessionMark()
  for (const [version, bytes] of [
    ['2', 'wrong'],
    ['3', 'x'.repeat(18)],
    ['3', 'bad'],
    ['3', 'x'.repeat(17)],
  ]) {
    answerOp(account.api, ops.get_version, ({ path }) => {
      expect(path).toEqual({ ik, version: 3 })
      return new Response(bytes, { headers: { 'X-Backup-Version': version } })
    })
    await expect(downloadBackup(account, entry, signal)).rejects.toThrow('could not be read')
  }
})

test('a change of session while preparing a backup stops the upload', async () => {
  const account = accountWithBackups(true)
  await expect(
    saveBackup(
      account,
      ik,
      0,
      pass,
      kdf,
      async () => {
        account.lifetime.endSession()
        return new Uint8Array(20)
      },
      new AbortController().signal
    )
  ).rejects.toThrow('account changed')
})

test('a deleted backup resumes its version sequence with a freshly sealed copy', async () => {
  const account = accountWithBackups(true)
  const signal = account.lifetime.sessionMark()
  const attempts: number[] = []
  let stored = new Blob()
  answerOp(account.api, ops.put_backup, ({ path, query, body }) => {
    expect(path.ik).toBe(ik)
    attempts.push(query.version)
    if (query.version === 1)
      throw responseError(
        new Response(null, { status: 409, headers: { 'X-Backup-Version': '2' } }),
        null
      )
    stored = body
    return { ...entry, size: body.size }
  })
  const data = new TextEncoder().encode('private identity data')
  const saved = await saveBackup(account, ik, 0, pass, kdf, async () => data, signal)
  expect(attempts).toEqual([1, 3])
  expect(await stored.text()).not.toContain('private identity data')
  expect(await stored.text()).not.toContain(pass)
  expect(data.every(v => v === 0)).toBe(true)
  answerOp(
    account.api,
    ops.get_version,
    () => new Response(stored, { headers: { 'X-Backup-Version': '3' } })
  )
  const copy = await downloadBackup(account, saved, signal)
  expect(copy.backup).toEqual({ site: 'site', username: 'alex', ik, version: 3 })
  await expect(open(copy.section, pass)).rejects.toThrow(WRONG_PASS)
}, 60000)

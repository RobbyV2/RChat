import { expect, test } from 'bun:test'
import { useState } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { useAdminDraft } from '../../components/admin/config_state'
import { ops, type PublicSettings } from '../api/gen'
import { Ended } from '../store'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

function afterSave<T>(submitted: T, ...edits: T[]): T | null {
  const values = [submitted, ...edits]
  let finish: () => void
  let result: T | null = null
  function Editor() {
    const [step, advance] = useState(0)
    const { draft, setDraft, clearDraft } = useAdminDraft<T>()
    if (step === 1) finish = clearDraft
    if (step < values.length) setDraft(values[step])
    if (step === values.length) finish()
    if (step <= values.length) advance(step + 1)
    result = draft
    return null
  }
  renderToStaticMarkup(<Editor />)
  return result
}

test('publishing clears the submitted announcement and keeps a later edit with both dates', () => {
  const first = { message: 'Maintenance', start: '2027-02-01T10:00', end: '2027-02-01T12:00' }
  expect(afterSave(first)).toBeNull()
  for (const edit of [{ message: 'Back soon' }, { start: '' }, { end: '2027-02-01T13:00' }]) {
    const next = { ...first, ...edit }
    expect(afterSave(first, next)).toEqual(next)
  }
})

test('saving settings preserves later edits, including retyped text and an emptied list', () => {
  expect(afterSave('News')).toBeNull()
  expect(afterSave('News', 'Updates')).toBe('Updates')
  expect(afterSave('News', '', 'News')).toBe('News')
  expect(afterSave([{ label: 'News', url: 'https://example.org' }], [])).toEqual([])
})

test('a form can handle a failed settings save while other controls get the shared error', async () => {
  const account = testAccount('owner')
  const { updateSettings } = account.store.getState()
  answerOp(account.api, ops.admin_patch_settings, () => {
    throw new Error('Name is pinned')
  })
  const patch = { instance_name: 'News' }
  await expect(updateSettings(patch, true)).rejects.toThrow('Name is pinned')
  expect(account.store.getState().error).toBeNull()
  await updateSettings(patch)
  expect(account.store.getState().error).toBe('Name is pinned')
})

test('a save answered after the session ends cannot confirm the edit', async () => {
  const account = testAccount('owner')
  const { settings, updateSettings } = account.store.getState()
  const pending = Promise.withResolvers<PublicSettings>()
  answerOp(account.api, ops.admin_patch_settings, () => pending.promise)
  const saved = updateSettings({ instance_name: 'News' }, true)
  account.lifetime.endSession()
  pending.resolve(settings as PublicSettings)
  await expect(saved).rejects.toBeInstanceOf(Ended)
  expect(account.store.getState().settings).toBe(settings)
})

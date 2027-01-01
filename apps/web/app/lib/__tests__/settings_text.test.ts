import { expect, test } from 'bun:test'
import { editSettingText, saveSettingText, settingText, syncSettingText } from '../settings_text'

function editor(saved: string) {
  let session = new AbortController()
  let field = settingText(session.signal)
  const sync = () => {
    field = syncSettingText(field, session.signal, saved)
  }
  return {
    read: () => ({ ...field, text: field.draft ?? saved }),
    receive(text: string) {
      saved = text
      sync()
    },
    switchAccount() {
      session.abort()
      session = new AbortController()
      sync()
    },
    edit(draft: string | null) {
      field = editSettingText(field, draft)
      sync()
    },
    save(write: (text: string) => Promise<string | null>, invalid: string | null = null) {
      return saveSettingText(
        field,
        change => {
          field = change(field)
          sync()
        },
        write,
        invalid
      )
    },
  }
}

test('profile replies leave later edits intact, including a return to the previous value', async () => {
  for (const later of ['Next', 'Old', ' First ']) {
    const field = editor('Old')
    field.edit(' First ')
    const reply = Promise.withResolvers<string | null>()
    const saving = field.save(text => {
      expect(text).toBe(' First ')
      return reply.promise
    })
    field.edit('Next')
    field.edit(later)
    expect(field.read().pending).not.toBeNull()
    let duplicate = false
    await field.save(async () => {
      duplicate = true
      return null
    })
    expect(duplicate).toBe(false)
    field.receive('First')
    reply.resolve(null)
    await saving
    expect(field.read()).toMatchObject({ text: later, pending: null, done: false, error: null })
    field.edit(null)
    expect(field.read().text).toBe('First')
  }
})

test('an untouched save adopts the stored text and marks it saved until the next edit', async () => {
  const field = editor('Old')
  field.edit(' New ')
  await field.save(async () => {
    field.receive('New')
    return null
  })
  expect(field.read()).toMatchObject({ text: 'New', done: true, pending: null })
  field.edit('Another')
  expect(field.read().done).toBe(false)
})

test('creating a role clears only the name that was submitted', async () => {
  const field = editor('')
  field.edit('Crew')
  const reply = Promise.withResolvers<null>()
  const saving = field.save(() => reply.promise)
  field.edit('Fans')
  reply.resolve(null)
  await saving
  expect(field.read().text).toBe('Fans')
  await field.save(async () => null)
  expect(field.read().text).toBe('')
})

test('a role rename updates the original name without replacing another edit', () => {
  const { signal } = new AbortController()
  const submitted = editSettingText(settingText(signal), 'Team')
  expect(syncSettingText(submitted, signal, 'Team').draft).toBeNull()
  for (const later of ['Crew', 'Helpers']) {
    const next = editSettingText(submitted, later)
    const waiting = syncSettingText(next, signal, 'Crew', true)
    expect(syncSettingText(waiting, signal, 'Team').draft).toBe(later)
  }
})

test('validation and server errors stay with the edit they describe', async () => {
  const field = editor('Old')
  field.edit('Wrong')
  await field.save(async () => null, 'Invalid')
  expect(field.read()).toMatchObject({ text: 'Wrong', error: 'Invalid', pending: null })
  await field.save(async () => 'Reserved')
  expect(field.read()).toMatchObject({ text: 'Wrong', error: 'Reserved', pending: null })
  const saving = field.save(async () => 'Reserved')
  field.edit('Corrected')
  await saving
  expect(field.read()).toMatchObject({ text: 'Corrected', error: null, pending: null, done: false })
})

test('a reply for one account cannot release another account’s save', async () => {
  const field = editor('Old')
  field.edit('First')
  const first = field.save(async () => 'Rejected')
  field.switchAccount()
  expect(field.read().text).toBe('Old')
  field.edit('Second')
  const reply = Promise.withResolvers<null>()
  const second = field.save(() => reply.promise)
  await first
  expect(field.read()).toMatchObject({ text: 'Second', error: null, done: false })
  expect(field.read().pending).not.toBeNull()
  field.receive('Second')
  reply.resolve(null)
  await second
  expect(field.read()).toMatchObject({ text: 'Second', done: true, pending: null })
})

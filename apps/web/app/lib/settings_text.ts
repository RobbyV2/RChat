import { errorText } from './slices/ctx'

export interface SettingText {
  session: AbortSignal
  draft: string | null
  pending: symbol | null
  error: string | null
  done: boolean
}

// A null draft follows the stored value, including any cleanup the server applies.
export const settingText = (session: AbortSignal): SettingText => ({
  session,
  draft: null,
  pending: null,
  error: null,
  done: false,
})

export const editSettingText = (field: SettingText, draft: string | null): SettingText => ({
  ...field,
  draft,
  error: null,
  done: false,
})

export function syncSettingText(
  field: SettingText,
  session: AbortSignal,
  saved: string,
  awaitingChange = false
) {
  if (field.session !== session || (!field.pending && !awaitingChange && field.draft === saved)) {
    return settingText(session)
  }
  return field
}

export async function saveSettingText(
  field: SettingText,
  update: (change: (current: SettingText) => SettingText) => void,
  write: (text: string) => Promise<string | null>,
  invalid: string | null
) {
  if (field.pending || field.session.aborted || field.draft === null) return
  if (invalid) {
    update(current => ({ ...current, error: invalid }))
    return
  }
  const submitted = { ...field, pending: Symbol(), error: null, done: false }
  update(() => submitted)
  const error = await write(field.draft).catch(errorText)
  update(current => {
    if (current.pending !== submitted.pending) return current
    // Each edit replaces the field, even if the user types the same text again.
    if (current !== submitted) return { ...current, pending: null }
    if (error) return { ...current, pending: null, error }
    return { ...settingText(current.session), done: true }
  })
}

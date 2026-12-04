// Edits a settings form holds until they are saved: the settings page shows one bar for all of
// them, and no way out of the page or the section leaves them behind unsaved.

// A form's edits as it reports them.
export interface PendingEdit {
  dirty: boolean
  // Whether the edits can be saved as they are.
  valid: boolean
  saving: boolean
  save: () => void
  reset: () => void
}

// What the bar shows for every form of a page: whether any holds edits, and whether all of them
// can be saved now.
export const pendingOf = (forms: Iterable<PendingEdit>) => {
  const dirty = [...forms].filter(form => form.dirty)
  return {
    dirty: dirty.length > 0,
    saving: dirty.some(form => form.saving),
    canSave: dirty.length > 0 && dirty.every(form => form.valid && !form.saving),
  }
}

// Saves or resets every form that holds edits.
export const saveAll = (forms: Iterable<PendingEdit>) => {
  for (const form of forms) if (form.dirty && form.valid && !form.saving) form.save()
}

export const resetAll = (forms: Iterable<PendingEdit>) => {
  for (const form of forms) if (form.dirty && !form.saving) form.reset()
}

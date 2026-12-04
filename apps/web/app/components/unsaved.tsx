'use client'

import {
  createContext,
  useContext,
  useId,
  useLayoutEffect,
  useState,
  useSyncExternalStore,
} from 'react'
import { pendingOf, resetAll, saveAll, type PendingEdit } from '../lib/unsaved'
import { Button } from './controls'
import { Inset, Row, Surface } from './layout'

// The edits the forms of one settings page hold, and whether the bar is asked to stand out.
export interface Unsaved {
  report: (id: string, edit: PendingEdit | null) => void
  forms: () => PendingEdit[]
  // Runs `leave` unless edits wait; then the bar stands out and nothing else happens.
  guard: (leave: () => void) => void
  flashed: () => number
  version: () => number
  subscribe: (changed: () => void) => () => void
}

export const unsavedEdits = (): Unsaved => {
  const forms = new Map<string, PendingEdit>()
  let flashed = 0
  let version = 0
  const listeners = new Set<() => void>()
  const tell = () => {
    version += 1
    listeners.forEach(changed => changed())
  }
  return {
    report: (id, edit) => {
      const was = forms.get(id)
      if (edit === null) forms.delete(id)
      else forms.set(id, edit)
      if (was?.dirty !== edit?.dirty || was?.valid !== edit?.valid || was?.saving !== edit?.saving)
        tell()
    },
    forms: () => [...forms.values()],
    guard: leave => {
      if (!pendingOf(forms.values()).dirty) return leave()
      flashed += 1
      tell()
    },
    flashed: () => flashed,
    version: () => version,
    subscribe: changed => {
      listeners.add(changed)
      return () => void listeners.delete(changed)
    },
  }
}

const Edits = createContext<Unsaved | null>(null)

export const UnsavedProvider = Edits.Provider

// Tells the settings page around the form what edits it holds, so the page's bar saves or resets
// them. A form outside a settings page keeps its own buttons: `false` says so.
export function useUnsaved(edit: PendingEdit): boolean {
  const page = useContext(Edits)
  const id = useId()
  useLayoutEffect(() => page?.report(id, edit))
  useLayoutEffect(() => () => page?.report(id, null), [page, id])
  return page !== null
}

// At the bottom of a settings page while its forms hold edits: Reset and Save changes. A way out
// that would leave them makes it stand out once.
export function UnsavedBar({ page }: { page: Unsaved }) {
  useSyncExternalStore(page.subscribe, page.version, () => 0)
  const forms = page.forms()
  const { dirty, saving, canSave } = pendingOf(forms)
  const flashed = page.flashed()
  const [seen, setSeen] = useState(flashed)
  if (!dirty) {
    if (seen !== flashed) setSeen(flashed)
    return null
  }
  return (
    <Inset pad="md" safe place="shrink-0">
      <Surface
        data-unsaved-bar=""
        data-held={flashed === seen ? undefined : flashed % 2 ? 'a' : 'b'}
        role="region"
        aria-label="Unsaved changes"
        pad="md"
        inset="bar"
        tone="highest"
        radius="xl"
        elevation={2}
        place="shrink-0"
      >
        <Row gap="md" wrap justify="between">
          <span role="status" className="min-w-0 text-sm">
            {flashed !== seen ? 'Save or reset your changes first.' : 'You have unsaved changes.'}
          </span>
          <Row gap="sm">
            <Button onClick={() => resetAll(page.forms())} disabled={saving}>
              Reset
            </Button>
            <Button variant="filled" onClick={() => saveAll(page.forms())} disabled={!canSave}>
              {saving ? 'Saving' : 'Save changes'}
            </Button>
          </Row>
        </Row>
      </Surface>
    </Inset>
  )
}

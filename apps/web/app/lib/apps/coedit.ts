import { createStore } from 'zustand/vanilla'
import { refusalOf } from '../api_errors'
import type { Cancel, Scheduler } from '../clock'
import {
  canRequestMerge,
  documentValue,
  mergeDocument,
  sameDocument,
  sameSheetLayout,
  type LiveValue,
} from './structured'
import { sheetCalculations, type Calculate, type Calculation } from './structured_values'

type Reply = { version: number; value: unknown; base?: string | null; vector: string }
type Revision = Omit<Reply, 'value'> & { value: LiveValue }
type Edit = { version: number; value: LiveValue; base?: string }
export interface CoeditSource {
  read(signal: AbortSignal, since?: string): Promise<Reply>
  write(signal: AbortSignal, body: Edit): Promise<Reply>
  values?: Calculate
  watch?: (withdraw: () => void) => Cancel
}

export interface CoeditView {
  draft: LiveValue | null
  latest: LiveValue | null
  calculation: Calculation
  replacement: number
  version: number
  edits: number
  dirty: boolean
  conflict: boolean
  revoked: boolean
  busy: 'reading' | 'saving' | null
  error: string | null
}

const blank: CoeditView = {
  draft: null,
  latest: null,
  calculation: null,
  replacement: 0,
  version: 0,
  edits: 0,
  dirty: false,
  conflict: false,
  revoked: false,
  busy: null,
  error: null,
}

const DELAY = 700
const POLL = 3000

function inaccessible(error: unknown) {
  const { status, kind, message } = refusalOf(error)
  return (
    [401, 403, 404, 410].includes(status ?? 0) ||
    (status === null && kind === 'unknown' && message === 'Not found') ||
    [
      'denied',
      'sign_in',
      'ended',
      'perm',
      'locked',
      'off_app',
      'off_server',
      'off_account',
      'off_site',
      'blocked',
      'banned',
      'encrypted',
      'encryption',
    ].includes(kind)
  )
}

// One controller per open editor. Never put a document or its opaque merge
// base in global state, browser storage, a URL or a different account's queue.
export function coeditSession({
  source,
  kind = 'text',
  maxKiB = 1024,
  session,
  time,
  onSaved,
}: {
  source: CoeditSource
  kind?: string
  maxKiB?: number
  session: AbortSignal
  time: Pick<Scheduler, 'after' | 'every'>
  onSaved: () => void
}) {
  const store = createStore<CoeditView>(() => blank)
  const { getState: get, setState: set } = store
  let known: Revision | null = null
  let draft: LiveValue | null = null
  let conflict = false
  let awaitingLatest = false
  let visible = false
  let authorized = false
  let revoked = false
  let connected = false
  let request: AbortController | undefined
  let debounce: Cancel | undefined
  let poll: Cancel | undefined
  let queued = false
  let resumeSave = false
  let minimumVersion = 0
  let held = false
  let edits = 0
  let replacement = 0
  // A lost response does not prove that the write failed. Read before trying
  // again, even if the person has already started typing the next change.
  let sent: LiveValue | null = null
  const calculations = sheetCalculations(
    time,
    source.values,
    calculation => set({ calculation }),
    error => {
      if (!inaccessible(error)) return false
      revoke()
      return true
    }
  )

  const active = () => connected && visible && !session.aborted && !revoked
  const dirty = () => !!known && (draft !== known.value || sent !== null || conflict)
  function publish() {
    if (dirty() || !authorized || !known || known.version < minimumVersion) calculations.clear()
    else calculations.refresh(known.value, known.version)
    set({
      draft: authorized ? draft : null,
      latest: authorized && known && !awaitingLatest ? known.value : null,
      version: authorized && known ? known.version : 0,
      edits,
      replacement,
      dirty: dirty(),
      conflict: authorized && conflict,
    })
  }

  function authorize() {
    authorized = true
    publish()
    if (resumeSave) {
      resumeSave = false
      schedule()
    }
  }

  function pause() {
    if (dirty() && !held && !conflict && (debounce || request || queued)) resumeSave = true
    visible = authorized = queued = false
    debounce?.()
    poll?.()
    poll = debounce = undefined
    request?.abort()
    request = undefined
    calculations.clear()
    // A hidden page cannot present the old text when shown again. Only a
    // fresh, successful read may reveal an in-memory pending edit.
    if (!dirty()) {
      draft = null
      known = null
    }
    set({ ...blank, dirty: dirty(), revoked }, true)
  }

  function erase() {
    resumeSave = false
    draft = sent = known = null
    awaitingLatest = conflict = false
    pause()
  }

  function revoke(notify = true) {
    if (revoked || !connected) return
    revoked = true
    erase()
    if (notify && !session.aborted) onSaved()
  }

  // A failed or stale read must not label the old base "latest" and let a
  // user discard a draft without seeing the version they would keep.
  function waitForReview() {
    sent = null
    conflict = awaitingLatest = true
    queued = false
    publish()
  }

  function accept(reply: Reply, acknowledged?: LiveValue) {
    const value = documentValue(kind, reply?.value)
    if (
      value === null ||
      !Number.isSafeInteger(reply.version) ||
      reply.version < 1 ||
      (reply.base != null && typeof reply.base !== 'string')
    ) {
      revoke()
      return false
    }
    const prior = known
    const next = prior && sameDocument(value, prior.value) ? prior.value : value
    if (
      reply.version < minimumVersion ||
      (prior &&
        (reply.version < prior.version ||
          (reply.version === prior.version &&
            (next !== prior.value || acknowledged !== undefined))))
    ) {
      if (dirty() && (conflict || acknowledged !== undefined || typeof draft !== 'string'))
        waitForReview()
      set({ error: 'Could not verify the latest version. Refresh before saving.' })
      return false
    }
    awaitingLatest = false
    minimumVersion = reply.version
    if (acknowledged !== undefined) conflict = false
    const previousDraft = draft
    if (!prior || draft === null) draft = next
    else if (sameDocument(draft, next)) {
      draft = next
      conflict = false
    } else if (!conflict) {
      // If the server merged an edit while a POST was running, rebase only
      // the keystrokes entered *after* submission onto the returned text.
      const previous =
        acknowledged ?? (sent !== null && sameDocument(next, sent) ? next : prior.value)
      if (
        sent !== null &&
        acknowledged === undefined &&
        reply.version > prior.version &&
        !sameDocument(next, sent)
      ) {
        conflict = true
      } else if (
        typeof previous !== 'string' &&
        previous !== next &&
        draft !== previous &&
        acknowledged === undefined &&
        sent === null
      ) {
        // Retain the exact base, version and local document for the server.
        // Replacing them with the new revision would overwrite remote changes.
        if (prior.base && canRequestMerge(previous, draft, next)) {
          authorize()
          return true
        }
        conflict = true
      } else {
        const merged = mergeDocument(previous, draft, next)
        if (merged === null) conflict = true
        else draft = sameDocument(merged, next) ? next : merged
      }
    }
    // Reset positional selections after a remote structure change, but keep
    // the active tab and cell in place for ordinary spreadsheet edits.
    if (
      previousDraft !== null &&
      typeof previousDraft !== 'string' &&
      !sameDocument(previousDraft, draft) &&
      !sameSheetLayout(previousDraft, draft)
    )
      replacement++
    known = { version: reply.version, value: next, base: reply.base, vector: reply.vector }
    sent = null
    authorize()
    if (prior && reply.version > prior.version) onSaved()
    return true
  }

  type Intent = 'refresh' | 'save' | { version: number; value: LiveValue }
  async function sync(intent: Intent) {
    if (!active()) return
    if (request) {
      if (intent === 'save') queued = true
      return
    }
    const current = new AbortController()
    request = current
    const { signal } = current
    const live = () => request === current && !signal.aborted && active()
    function retryAfterRefresh() {
      if (intent === 'save' && dirty() && !conflict && !held) resumeSave = true
    }
    const before = edits
    let writing = false
    set({ busy: 'reading', ...(intent !== 'refresh' && { error: null }) })
    try {
      const vector = known?.vector
      const since = vector && /^[A-Za-z0-9_-]{1,1024}$/.test(vector) ? vector : undefined
      const fresh = await source.read(signal, since)
      if (!live()) return
      if (!accept(fresh)) return retryAfterRefresh()
      if (!live()) return
      if (!dirty()) set({ error: null })
      if (intent === 'refresh' || held || !known || draft === null || !dirty() || before !== edits)
        return
      const resolving = typeof intent !== 'string'
      if (resolving) {
        if (!conflict || known.version !== intent.version || draft !== intent.value) {
          set({ error: 'The document changed again. Review the latest version before saving.' })
          return
        }
      } else if (conflict) return

      const submitted = draft
      // All record fields together must fit in 1 MiB. Keep an oversized
      // draft available to trim or export instead of repeatedly posting it.
      const limit = Math.min(maxKiB, 1024)
      const encoded = JSON.stringify(submitted)
      if (
        encoded.length * 3 > limit * 1024 &&
        new TextEncoder().encode(encoded).length > limit * 1024
      ) {
        set({
          error: `The draft exceeds ${limit} KiB. Save a local copy or shorten it before saving.`,
        })
        return
      }
      // Explicit conflict resolution is strict. For ordinary edits only the
      // token returned alongside this exact version can authorize a merge.
      const body: Edit = { version: known.version, value: submitted }
      if (!resolving && known.base) body.base = known.base
      sent = submitted
      writing = true
      set({ busy: 'saving', error: null })
      const answer = await source.write(signal, body)
      if (!live()) return
      accept(answer, submitted)
    } catch (error) {
      if (!live()) return
      const reason = refusalOf(error)
      if (inaccessible(error)) {
        revoke()
        return
      }
      if (writing && (reason.status === 409 || reason.kind === 'conflict')) {
        waitForReview()
        set({ error: 'The document changed. Review both versions before saving.' })
        // Never automatically retry a rejected replacement.
        try {
          const fresh = await source.read(signal)
          if (live() && accept(fresh) && !dirty()) set({ error: null })
        } catch (readError) {
          if (!live()) return
          if (inaccessible(readError)) revoke()
          else set({ error: 'Could not get the latest version. Your draft is still here.' })
        }
      } else {
        if (writing && reason.status && reason.status < 500) sent = null
        // A poll or the online event must first read and merge the current
        // version. Never repeat an explicit replacement or a refused write.
        if (reason.kind === 'offline' || reason.kind === 'unavailable') retryAfterRefresh()
        publish()
        set({
          error: dirty()
            ? 'Could not save. Your changes are still in this editor.'
            : 'Could not refresh the document.',
        })
      }
    } finally {
      if (live()) {
        request = undefined
        set({ busy: null })
        if (queued) {
          queued = false
          if (dirty() && !conflict) void sync('save')
        }
      }
    }
  }

  const refresh = () => sync('refresh')
  function resume() {
    if (visible || !connected || session.aborted || revoked) return
    visible = true
    poll = time.every(POLL, () => void refresh())
    void refresh()
  }

  function save() {
    debounce?.()
    debounce = undefined
    if (!held && authorized && dirty() && !conflict) {
      resumeSave = false
      return sync('save')
    }
  }

  function schedule() {
    queued = false
    debounce?.()
    debounce = undefined
    if (active() && !held && dirty() && !conflict) debounce = time.after(DELAY, () => void save())
  }

  function edit(value: LiveValue) {
    if (!active() || !authorized || !known || draft === value) return
    const next = documentValue(kind, value)
    if (next === null) {
      set({ error: 'This edit is not a valid document. The previous draft is still here.' })
      return
    }
    draft = sameDocument(known.value, next) ? known.value : next
    edits++
    schedule()
    publish()
  }

  return {
    store,
    refresh,
    pause,
    resume,
    edit,
    save,
    calculate() {
      if (active() && authorized && known && known.version >= minimumVersion && !dirty())
        calculations.refresh(known.value, known.version, true)
    },
    observe(version: number) {
      // The surrounding inspector polls records independently. A document
      // reply that predates that projection must not become a write base.
      if (version <= minimumVersion) return
      minimumVersion = version
      calculations.clear()
      if (conflict) waitForReview()
      return refresh()
    },
    hold(value: boolean) {
      held = value
      edits++
      schedule()
    },
    connect(show = true) {
      connected = true
      session.addEventListener('abort', erase)
      const stopWatching = source.watch?.(() => revoke(false))
      if (show) resume()
      return () => {
        stopWatching?.()
        session.removeEventListener('abort', erase)
        connected = false
        erase()
      }
    },
    resolve(version: number, value: LiveValue, use: 'mine' | 'theirs') {
      if (
        !active() ||
        !authorized ||
        !conflict ||
        awaitingLatest ||
        get().busy ||
        version !== known?.version ||
        draft !== value
      )
        return
      if (use === 'mine') return sync({ version, value })
      draft = known.value
      replacement++
      conflict = false
      set({ error: null })
      publish()
    },
  }
}

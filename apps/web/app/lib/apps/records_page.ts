import { createStore } from 'zustand/vanilla'
import { missing, refusalOf } from '../api_errors'
import type { AppClient, AppRecord, AppWrite } from './installed'

type Client = Pick<AppClient, 'query' | 'write'>
type Page = {
  records: AppRecord[]
  q: string
  previous: string[]
  next: string | null
  loading: boolean
  saving: boolean
  error: unknown
  notice: string
}
const empty = (q = ''): Page => ({
  records: [],
  q,
  previous: [],
  next: null,
  loading: false,
  saving: false,
  error: null,
  notice: '',
})

// One mounted account, installation and collection. History holds only opaque cursors,
// never the previous pages' records (which may already have changed audience).
export function recordPager(client: Client, app: number, collection: string, session: AbortSignal) {
  const store = createStore<Page>(() => empty())
  const { getState: get, setState: set } = store
  let read: AbortController | undefined
  let write: AbortController | undefined
  let stopped = false

  const clear = () => {
    stopped = true
    read?.abort()
    write?.abort()
    read = write = undefined
    set(empty())
  }

  async function load(previous: string[], q: string, notice = '') {
    if (stopped || session.aborted || write) return
    read?.abort()
    const request = new AbortController()
    const { signal } = request
    read = request
    const cursor = previous.at(-1)
    const moving = q !== get().q || previous !== get().previous
    set({ ...(moving ? empty(q) : {}), previous, loading: true, error: null, notice })
    try {
      const result = await client.query(
        app,
        { collection, limit: 50, ...(cursor && { cursor }), ...(q && { q }) },
        signal
      )
      if (signal.aborted || session.aborted) return
      set({
        records: result.records,
        next: result.more && result.cursor !== cursor ? result.cursor : null,
        loading: false,
      })
    } catch (error) {
      if (signal.aborted || session.aborted) return
      const why = refusalOf(error)
      if (cursor && why.kind === 'invalid' && why.fields.includes('cursor')) {
        await load([], q)
        return
      }
      // A momentary network failure shouldn't destroy a draft. Losing access must
      // remove the old page immediately, including anything open in the inspector.
      if (['offline', 'unavailable', 'rate', 'capacity'].includes(why.kind)) {
        set({ error, loading: false })
      } else set({ ...empty(q), error: missing(error) ? null : error })
    } finally {
      if (read === request) read = undefined
    }
  }

  async function save(change: AppWrite) {
    if (stopped || session.aborted || write) return false
    read?.abort()
    read = undefined
    const request = new AbortController()
    const { signal } = request
    write = request
    set({ saving: true, loading: false, notice: '' })
    try {
      const { records } = await client.write(app, [change], signal)
      if (signal.aborted || session.aborted) return false
      write = undefined
      if (change.op === 'create') {
        const first = empty()
        set({ ...first, records })
        void load(first.previous, '', 'Record created.')
        return true
      }
      const page = get()
      // Replace entire records. A field omitted from the answer may now be masked.
      const rows = page.records.flatMap(row =>
        row.id === change.id ? records.filter(r => r.id === row.id) : [row]
      )
      set({ saving: false, records: rows })
      const previous = !rows.length ? page.previous.slice(0, -1) : page.previous
      void load(previous, page.q, change.op === 'delete' ? 'Record deleted.' : 'Changes saved.')
      return true
    } catch (error) {
      if (signal.aborted || session.aborted) return false
      write = undefined
      set({ saving: false })
      if (!missing(error)) throw error
      void load([], get().q)
      return false
    }
  }

  const refresh = () => {
    const page = get()
    if (!read && !write) return load(page.previous, page.q, page.notice)
  }
  return {
    store,
    refresh,
    reload: () => load(get().previous, get().q),
    save,
    search: (q: string) => load([], q.trim()),
    next: () => {
      const { previous, next, q } = get()
      if (next) return load([...previous, next], q)
    },
    back: () => load(get().previous.slice(0, -1), get().q),
    connect() {
      stopped = false
      session.addEventListener('abort', clear)
      void refresh()
      return () => {
        session.removeEventListener('abort', clear)
        clear()
      }
    },
  }
}

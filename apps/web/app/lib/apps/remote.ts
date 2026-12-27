import { createStore } from 'zustand/vanilla'
import type { AppSignal } from '../api/gen'
import { refusalOf } from '../api_errors'
import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import type { Cancel } from '../clock'
import { conflict, Refused } from '../refusal'
import { arr, exactObject, int, jsonObject, lit, obj } from '../schema'
import type { AppQuery, AppRecord, AppWrite } from './installed'
import {
  actionReply,
  documentBody,
  documentReply,
  InvalidReply,
  nameOf,
  openReply,
  pageReply,
  signalReply,
  signalsReply,
  writeReply,
  type Input,
  type Method,
  type Opened,
} from './remote_protocol'
import { remoteScope, remoteTarget, type RemoteTarget } from './remote_scope'
import type { LiveValue } from './structured'

const envelope = exactObject(
  obj({
    data: jsonObject,
    expires_at: int({ min: 1 }),
    pushes: arr(exactObject(obj({ reload: lit(true) })), { max: 1 }),
  })
)

interface View {
  app: Opened | null
  expires: number
  listening: boolean
  events: AppSignal[]
  invalidated: number
  notice: string | null
}

const empty: View = {
  app: null,
  expires: 0,
  listening: false,
  events: [],
  invalidated: 0,
  notice: null,
}
const ended = 'The remote session ended. Join again to check access.'

// Remote IDs are only ever sent in the body of this account's relay operation.
// Neither a lease nor an account secret is supplied to the browser by the peer.
export function remoteSession(account: AccountSession, target: RemoteTarget) {
  const scope = remoteScope(account)
  const { origin, app } = remoteTarget(target.origin, String(target.app), scope.local)
  if (origin === account.conn.origin) throw new Error('Choose an app on a different instance.')
  const store = createStore<View>(() => empty)
  const { getState: get, setState: set } = store
  const life = new AbortController()
  const { signal } = life
  let generation = new AbortController()
  let stop: Cancel | undefined
  let renew: Cancel | undefined
  let expire: Cancel | undefined
  let deadline = 0
  let opened: Opened | null = null
  let visible = true
  let started = false
  let refreshing = false
  let preview: string | undefined
  let queue = Promise.resolve()

  function close(notice = ended) {
    if (signal.aborted) return
    life.abort()
    generation.abort()
    stop?.()
    expire?.()
    renew?.()
    opened = null
    preview = undefined
    set({ ...empty, notice }, true)
  }

  function active() {
    if (
      !scope.allowed() ||
      (deadline && (account.time.now() >= get().expires || account.time.elapsed() >= deadline))
    )
      close()
    return visible && !signal.aborted
  }

  // A renewal rotates the server-side lease. Serialize it with member calls,
  // including requests queued while an earlier one is still being checked.
  function call<T>(
    method: Method,
    input: Input,
    read: (value: unknown) => T,
    cancel?: AbortSignal
  ): Promise<T> {
    const request = AbortSignal.any([
      signal,
      scope.session,
      generation.signal,
      ...(cancel ? [cancel] : []),
    ])
    const seen = get().invalidated
    // Take an immutable copy of the arguments as reviewed, before a pending
    // renewal or other call can delay their dispatch.
    const payload = structuredClone(input)
    const check = () => {
      request.throwIfAborted()
      if (!active() || (method !== 'open' && !opened)) throw new Error(ended)
    }
    const run = async () => {
      check()
      if (
        seen !== get().invalidated &&
        (method === 'write' || method === 'doc_edit' || method === 'run')
      )
        throw new Error('The remote app changed. Review the latest records first.')
      try {
        const answer = await sendTo(
          account,
          ask.call(ops.remote_app_call, {
            path: { method },
            body: { origin, app, input: payload },
            signal: request,
            timeoutMs: 30000,
          })
        )
        check()
        const parsed = envelope.parse(answer)
        if (!parsed.ok) throw new InvalidReply()
        const { data, expires_at, pushes } = parsed.value
        const result = read(data)
        if (method === 'open' || method === 'subscribe') {
          const remaining = Math.min(300000, expires_at - account.time.now())
          if (remaining <= 0) throw new InvalidReply()
          deadline = account.time.elapsed() + remaining
          expire?.()
          expire = account.time.after(remaining, () => close())
          set({ expires: expires_at })
        } else if (expires_at !== get().expires) throw new InvalidReply()
        if (pushes.length) {
          if (method !== 'subscribe') throw new InvalidReply()
          preview = undefined
          set({ invalidated: get().invalidated + 1 })
        }
        return result
      } catch (error) {
        check()
        const why = refusalOf(error)
        if (
          error instanceof InvalidReply ||
          [401, 403, 404, 410].includes(why.status ?? 0) ||
          [
            'sign_in',
            'denied',
            'off_app',
            'off_account',
            'off_server',
            'off_site',
            'blocked',
            'banned',
            'perm',
          ].includes(why.kind)
        ) {
          close('This remote app is no longer available to this account.')
          throw new Error(ended, { cause: error })
        }
        if (why.status === 409 || why.kind === 'conflict')
          throw new Refused(conflict('The remote record changed. Refresh and review it again.'))
        throw new Error(
          'The remote instance could not complete this request. Refresh to check the result.',
          { cause: error }
        )
      }
    }
    const answer = queue.then(run)
    queue = answer.then(
      () => {},
      () => {}
    )
    return answer
  }

  function schedule() {
    renew?.()
    if (!active() || !opened) return
    const wait = Math.min(
      get().listening ? 3000 : 20000,
      Math.max(1000, (deadline - account.time.elapsed()) / 2)
    )
    renew = account.time.after(wait, () => void refresh())
  }

  async function refresh() {
    if (!active() || !opened || refreshing) return
    refreshing = true
    renew?.()
    const current = generation
    try {
      const events = await call('subscribe', {}, signalsReply)
      if (current === generation && active())
        set({ app: opened, events: get().listening ? events : [] })
    } catch {
      // A lost acknowledgement can leave us without a current lease. Never
      // silently reopen the app or continue to show the previous material.
      if (current === generation) close()
    } finally {
      if (current === generation) {
        refreshing = false
        schedule()
      }
    }
  }

  async function open() {
    if (started || signal.aborted) return
    started = true
    if (!active()) return
    stop = scope.watch(() => close())
    try {
      const result = await call('open', {}, value => openReply(value, app))
      if (!active()) return
      opened = result
      set({ app: result })
      schedule()
    } catch {
      close('Could not join this remote app. Check the origin, installation number and your grant.')
    }
  }

  function visibility(shown: boolean) {
    if (signal.aborted || visible === shown) return
    visible = shown
    if (!shown) {
      if (!opened) return close()
      renew?.()
      generation.abort()
      generation = new AbortController()
      preview = undefined
      queue = Promise.resolve()
      refreshing = false
      set({ app: null, events: [], listening: false })
    } else void refresh()
  }

  // Only explicitly supported operations. Local app clients and their
  // inspector controls are intentionally not exposed by this object.
  function ensureOpen() {
    if (!active() || !get().app || !opened) throw new Error(ended)
    return opened
  }
  return {
    origin,
    id: app,
    store,
    signal,
    open,
    close,
    visibility,
    refresh,
    listen(on: boolean) {
      ensureOpen()
      set({ listening: on, events: [] })
      if (on) void refresh()
      else schedule()
    },
    query(id: number, query: AppQuery, stop?: AbortSignal) {
      ensureOpen()
      if (id !== app) throw new Error('This is a different installation.')
      const { collection, cursor, limit, q } = query
      return call(
        'page',
        { collection: nameOf(collection), cursor, limit, q },
        v => pageReply(v, query),
        stop
      )
    },
    write(collection: string, write: AppWrite, stop?: AbortSignal) {
      ensureOpen()
      nameOf(collection)
      if (write.op === 'create' && write.collection !== collection)
        throw new Error('This is a different collection.')
      return call('write', { writes: [write] }, v => writeReply(v, collection, write), stop)
    },
    run(name: string, args: Input, confirmed: boolean, row?: AppRecord, stop?: AbortSignal) {
      const { revision } = ensureOpen()
      const input = {
        name: nameOf(name),
        args,
        revision,
        ...(row && { record: row.id, version: row.version }),
      }
      const reviewed = JSON.stringify(input)
      const matches = preview === reviewed
      preview = undefined
      if (confirmed && !matches) throw new Error('Preview this exact action before running it.')
      return call(
        'run',
        { ...input, confirmed, dry_run: !confirmed },
        v => {
          const reply = actionReply(v, revision, confirmed)
          if (!confirmed) preview = reviewed
          return reply
        },
        stop
      )
    },
    send(name: string, values: Input, stop?: AbortSignal) {
      ensureOpen()
      return call('signal', { name: nameOf(name), values }, signalReply, stop)
    },
    document(rec: string, field: string, stop?: AbortSignal) {
      ensureOpen()
      return call('doc_state', { rec, field: nameOf(field) }, documentReply, stop)
    },
    edit(
      rec: string,
      field: string,
      kind: string,
      version: number,
      value: LiveValue,
      base: string | null,
      stop?: AbortSignal
    ) {
      ensureOpen()
      const input = documentBody(rec, field, kind, version, value, base ?? undefined)
      return call('doc_edit', input, documentReply, stop)
    },
  }
}
export type RemoteSession = ReturnType<typeof remoteSession>

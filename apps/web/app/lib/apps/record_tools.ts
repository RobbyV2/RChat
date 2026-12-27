import { ask, ops, sendTo, type Ask } from '../asks'
import type { AccountSession } from '../client/session'
import { localOf } from '../e2ee/dm_mode'
import { limitsOf } from '../instance_limits'
import { invalidLine, notFound, Refused } from '../refusal'
import { myTimeoutEnds } from '../selectors'
import type { RChatState } from '../store_types'
import type { AppRecord, InstalledApp } from './installed'

export type MarkKind = 'star' | 'read'
export interface RecordReply {
  id: number
  author: string
  body: string
  created_at: number
  version: number
}
export interface RecordGrant {
  can_regrant?: boolean
  depth?: number
  id: number
  scope: string
  who: string
  priv: string
  expires?: number | null
}
export interface GrantRequest {
  can_regrant?: boolean
  who: string
  priv: string
  expires?: number
}

export const workspaceUser = (s: RChatState) =>
  !s.guest && !s.signedOut && !s.authExpired && s.me?.username.trim() ? s.me.username : null

export function dmAppLocked(s: RChatState, id: number) {
  const local = localOf(s.e2ee.modes, id)
  return local.ever || (s.settings.e2ee && local.encrypt) || !!s.e2ee.modes.dms[id]?.encrypt
}

export const recordViewer = (s: RChatState, app: InstalledApp, now: number) => {
  const viewer = workspaceUser(s)
  if (!viewer || !s.me || app.state !== 'on' || !s.settings.workspace_apps) return null
  if (app.dm != null) {
    const dm = s.dms.find(d => d.id === app.dm)
    if (!dm || dm.seal?.on || dm.closed || dmAppLocked(s, app.dm)) return null
  } else if (
    !app.server ||
    !s.me.servers.some(item => item.name === app.server) ||
    s.servers[app.server]?.seal?.on ||
    myTimeoutEnds(s, app.server, now)
  )
    return null
  return viewer
}

export function grantChoices(app: InstalledApp) {
  if (!app.can_manage || app.dm != null || app.state !== 'on') return []
  return (app.definition.privileges ?? []).filter(
    p =>
      /^[a-z][a-z0-9_]{0,39}$/.test(p.name) &&
      !['constructor', 'prototype'].includes(p.name) &&
      Object.keys(p).every(k => k === 'name' || k === 'label')
  )
}

export const grantMember = (who: string) => {
  if (!who?.startsWith('u:')) return null
  const user = who.slice(2)
  if (
    !user ||
    user !== user.trim() ||
    /[@\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(user) ||
    new TextEncoder().encode(user).length > 255
  )
    return null
  return user
}

export const supportedGrant = (app: InstalledApp, record: AppRecord, grant: RecordGrant) =>
  grant.scope === record.id &&
  Number.isSafeInteger(grant.id) &&
  grant.id > 0 &&
  !!grantMember(grant.who) &&
  grantChoices(app).some(p => p.name === grant.priv)

function validateExpiry(expires: number, now: number) {
  if (!Number.isSafeInteger(expires) || expires <= now || expires > now + 365 * 86400000)
    throw new Refused(invalidLine('expires', 'Choose an end date within the next 365 days.'))
}

export function grantRequest(
  name: string,
  privilege: string,
  date: string,
  now: number
): GrantRequest {
  const who = 'u:' + name.trim()
  if (!grantMember(who)) throw new Refused(invalidLine('who', 'Enter a local username without @.'))
  if (!date) return { who, priv: privilege }
  const expires = new Date(date).getTime()
  validateExpiry(expires, now)
  return { who, priv: privilege, expires }
}

export function canChangeReply(reply: RecordReply, viewer: string, writable: boolean) {
  return (
    writable &&
    !!reply.author &&
    reply.author === viewer &&
    Number.isSafeInteger(reply.id) &&
    reply.id > 0 &&
    Number.isSafeInteger(reply.version) &&
    reply.version > 0
  )
}

// This object holds no results. A record change or a change of viewer replaces the
// mounted tools, including any pending confirmation. A late answer must still pass
// the original account and session checks, even if the transport ignored its signal.
export function recordTools(account: AccountSession, app: InstalledApp, record: AppRecord) {
  const current = () => recordViewer(account.store.getState(), app, account.time.now())
  const session = account.lifetime.sessionMark()
  const viewer = current()
  const { id, collection, version, author } = record
  const { id: installation, revision, can_manage, server, dm } = app
  const path = { app: installation, id }
  const definition = app.definition.collections.find(c => c.name === collection)
  const rule = definition?.thread?.reply
  const writable =
    !!viewer &&
    (rule === 'true' ||
      (rule === 'me.admin' && can_manage) ||
      (rule === 'author == me' && record.author === viewer))
  const guard = (signal: AbortSignal) => {
    signal.throwIfAborted()
    if (
      !definition ||
      !viewer ||
      viewer !== current() ||
      account.mode !== 'shown' ||
      session !== account.lifetime.sessionMark() ||
      app.id !== installation ||
      app.can_manage !== can_manage ||
      app.server !== server ||
      app.dm !== dm ||
      app.revision !== revision ||
      record.id !== id ||
      record.version !== version ||
      record.collection !== collection ||
      record.author !== author
    )
      throw new Refused(notFound())
  }
  async function send<T>(stop: AbortSignal, build: (signal: AbortSignal) => Ask<T>) {
    const signal = AbortSignal.any([session, stop])
    guard(signal)
    try {
      return await sendTo(account, build(signal))
    } finally {
      guard(signal)
    }
  }

  const checkBody = (text: string) => {
    if (!writable) throw new Refused(notFound())
    if (!text.trim()) throw new Refused(invalidLine('body', 'Write a reply first.'))
    const max = limitsOf(account.store.getState().instance).message_chars
    if ([...text].length > max)
      throw new Refused(invalidLine('body', `Use at most ${max} characters.`))
    return text
  }

  return {
    session,
    viewer,
    writable,
    async mark(kind: MarkKind, cursor: string | undefined, stop: AbortSignal) {
      const result = await send(stop, signal =>
        ask.call(ops.app_marks, {
          path: { app: installation, kind },
          query: { cursor },
          signal,
        })
      )
      // A sparse first page cannot establish that a record is unmarked.
      if (result.records.some(row => row.id === id && row.collection === collection))
        return { marked: true }
      if (!result.more) return { marked: false }
      if (!result.cursor || result.cursor === cursor) throw new Error('Reload your marks.')
      return { cursor: result.cursor }
    },
    async setMark(kind: MarkKind, enabled: boolean, stop: AbortSignal) {
      const target = { ...path, kind }
      await send(stop, signal =>
        enabled
          ? ask.call(ops.app_mark, { path: target, signal })
          : ask.call(ops.app_unmark, { path: target, signal })
      )
    },
    async replies(cursor: string | undefined, stop: AbortSignal) {
      if (!rule) throw new Refused(notFound())
      return send(stop, signal => ask.call(ops.app_replies, { path, query: { cursor }, signal }))
    },
    async post(body: string, stop: AbortSignal) {
      await send(stop, signal =>
        ask.call(ops.app_reply, { path, body: { body: checkBody(body) }, signal })
      )
    },
    async edit(reply: RecordReply, body: string, stop: AbortSignal) {
      if (!author || !viewer || !canChangeReply(reply, viewer, writable))
        throw new Refused(notFound())
      await send(stop, signal =>
        ask.call(ops.app_edit_reply, {
          path: { ...path, reply: reply.id },
          body: { body: checkBody(body), version: reply.version },
          signal,
        })
      )
    },
    async remove(reply: RecordReply, stop: AbortSignal) {
      if (!author || !viewer || !canChangeReply(reply, viewer, writable))
        throw new Refused(notFound())
      await send(stop, signal =>
        ask.call(ops.app_delete_reply, {
          path: { ...path, reply: reply.id },
          query: { version: reply.version },
          signal,
        })
      )
    },
    async grants(after: number | undefined, stop: AbortSignal): Promise<RecordGrant[]> {
      if (!grantChoices(app).length) throw new Refused(notFound())
      const result = await send(stop, signal =>
        ask.call(ops.app_grants, {
          path: { app: installation },
          query: { scope: id, after },
          signal,
        })
      )
      return result.grants.filter(grant => grant.scope === id)
    },
    async grant(request: GrantRequest, stop: AbortSignal) {
      if (!grantMember(request.who) || !grantChoices(app).some(p => p.name === request.priv))
        throw new Refused(notFound())
      if (request.expires != null) validateExpiry(request.expires, account.time.now())
      const { who, priv, expires } = request
      await send(stop, signal =>
        ask.call(ops.app_grant, {
          path: { app: installation },
          body: {
            who,
            priv,
            expires,
            scope: id,
            ...(request.can_regrant ? { can_regrant: true } : {}),
          },
          signal,
        })
      )
    },
    async revoke(grant: RecordGrant, stop: AbortSignal, cascade = false) {
      if (
        !supportedGrant(app, record, grant) ||
        (grant.expires != null && grant.expires <= account.time.now())
      )
        throw new Refused(notFound())
      await send(stop, signal =>
        ask.call(ops.app_revoke, {
          path: { app: installation, id: grant.id },
          ...(cascade ? { query: { cascade: true } } : {}),
          signal,
        })
      )
    },
  }
}

export type RecordToolClient = ReturnType<typeof recordTools>

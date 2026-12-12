import {
  changeProblem,
  FORUMS_ENABLED,
  openingProblem,
  replyProblem,
  withActivity,
  type ForumOptions,
  type PostChange,
  type Vote,
} from '../../forum/rules'
import { canView, skipsSlowMode } from '../acl/rules'
import { canonical } from '../canonical'
import { forumEdits, forumSave } from '../chcfg'
import { forumFields } from '../forum_ops'
import { keyId } from '../keys'
import { chanFactsOf, channelOf, forumAccess } from '../state'
import { switchesIn } from './switches'
import * as messages from './messages'
import * as views from './views'
import { author } from './wire_helpers'
import type { ServerCtx } from './context'
import { ServerError, SlowModeError } from './types'

export type ForumAction =
  | { kind: 'change'; change: PostChange }
  | { kind: 'vote'; value: Vote }
  | { kind: 'wiki'; body: string }

const unknown = () => new ServerError('Post not found')

function access(cx: ServerCtx, room: string, ch: string) {
  const s = cx.sumOf(room)
  const channel = channelOf(s, ch)
  const member = s.members[cx.me]
  const f = chanFactsOf(s)
  if (
    !FORUMS_ENABLED ||
    channel?.kind !== 'forum' ||
    member?.m !== 'join' ||
    !canView(f, cx.me, ch) ||
    !views.canViewCh(cx, room, ch)
  )
    throw unknown()
  return { f, ...forumAccess(s, cx.me, ch, cx.clock.now(), f) }
}

// Called inside the ordinary send lock, including plain messages from a generic composer.
export async function forumMessage(
  cx: ServerCtx,
  room: string,
  ch: string,
  c: Record<string, unknown>
) {
  const { actor, options, f } = access(cx, room, ch)
  if (c.g || c.hook || c.via) throw new ServerError('This forum takes member posts only')
  const fields = forumFields('msg', c)
  if (fields?.kind === 'root') {
    const problem = openingProblem(
      {
        title: fields.title,
        tags: fields.tags,
        ptype: fields.type ?? options.default_type,
      },
      options,
      actor,
      fields.has
    )
    if (problem) throw new ServerError(problem)
    return c
  }
  if (typeof c.thread !== 'string') throw unknown()
  const root = await messages.threadRoot(cx, room, c.thread, ch)
  const [shown] = await cx.host.display(room, [root.id], cx.me)
  const post = shown?.forum?.post
  if (!post || shown?.hidden) throw unknown()
  let state = post.state
  if (state.answer && options.close_solved_after > 0) {
    const [row] = await views.withReplies(cx, room, ch, await views.rows(cx, room, [root]))
    if (!row) throw unknown()
    state = withActivity(state, options, (row.lastReply ?? row.ts) / 1000, cx.clock.now() / 1000)
  }
  const problem = replyProblem(state, actor)
  if (problem) throw new ServerError(problem)
  if (state.slow && !skipsSlowMode(f, cx.me, ch)) {
    const last = await cx.host.lastSent(room, cx.me, ch, root.id)
    if (last !== null) {
      const wait = last + state.slow * 1000 - cx.clock.now()
      if (wait > 0) throw new SlowModeError(wait)
    }
  }
  return { ...c, v: post.next, seen: post.seen }
}

export function applyForumAction(
  cx: ServerCtx,
  room: string,
  ch: string,
  target: string,
  action: ForumAction,
  current: () => boolean
) {
  return cx.locked(room, async () => {
    if (!current()) throw unknown()
    const record = await messages.message(cx, room, target)
    if (record.chan !== ch || record.redacted || record.purged || record.unreadable) throw unknown()
    const [shown] = await cx.host.display(room, [target], cx.me)
    const data = shown?.forum
    if (!data || shown?.hidden) throw unknown()
    const { actor, options } = access(cx, room, ch)
    if (!actor.send) throw unknown()
    const emit = (type: 'fpost' | 'vote' | 'wedit', fields: Record<string, unknown>) =>
      cx.emitNow(
        room,
        type,
        () => {
          if (!current()) throw unknown()
          return { ch, target, ...fields }
        },
        { L: 'c' }
      )
    if (action.kind === 'vote') {
      const val = action.value
      if (record.sender === cx.me) throw new ServerError('You cannot vote on your own message')
      if (options.votes === 'off' || (val === -1 && options.votes !== 'updown'))
        throw new ServerError('This vote is not available here')
      if (val !== 0 && val !== -1 && val !== 1) throw unknown()
      if (data.votes.mine === val) return target
      return emit('vote', { val, v: data.votes.next })
    }
    const post = data.post
    if (!post || record.thread) throw unknown()
    const { state, has, seen, next: v } = post
    if (action.kind === 'wiki') {
      if (switchesIn(cx, room, ch).part('edits') === null) throw unknown()
      if (
        has.poll ||
        !(actor.moderator || actor.id === state.author || (state.wiki && !state.locked))
      )
        throw unknown()
      const body = action.body.trim().normalize('NFC')
      if (!forumFields('wedit', { body, v })) throw new ServerError('Review the post text')
      return emit('wedit', { v, seen, body })
    }
    const change = action.change
    let reply: string | null = null
    if (change.field === 'answer' && change.value !== null) {
      const r = await messages.message(cx, room, change.value)
      if (r.chan === ch && r.thread === target && !r.redacted && !r.purged && !r.unreadable) {
        const [view] = await cx.host.display(room, [r.id], cx.me)
        if (view && !view.hidden) reply = r.id
      }
    }
    const problem = changeProblem(state, change, actor, {
      options,
      has,
      replyInPost: id => reply === id,
    })
    if (problem === 'Nothing to change') return target
    if (problem) throw new ServerError(problem)
    return emit('fpost', { v, seen, f: { [change.field]: change.value } })
  })
}

export function saveForum(
  cx: ServerCtx,
  room: string,
  ch: string,
  previous: ForumOptions,
  next: ForumOptions,
  current: () => boolean
) {
  return cx.locked(room, async () => {
    const check = () => {
      if (!current()) throw new ServerError('Forum not found')
      const live = access(cx, room, ch)
      if (!live.manage) throw new ServerError('Forum not found')
      return live.options
    }
    check()
    const dev = keyId((await author(cx)).dk.pk)
    const plan = await cx.host.plan(room, { a: cx.me, dev, t: 'chcfg', L: 'a' })
    const initial = canonical(previous)
    const unchanged = (live: ForumOptions) => {
      if (canonical(live) !== initial)
        throw new ServerError('These settings changed. Reload and try again.')
    }
    unchanged(check())
    const edits = forumEdits(next, new Set(Object.keys(cx.sumOf(room).roles)))
    const writes = forumSave(ch, previous, edits, plan.remaining ?? 0)
    // The room lock serializes all the writes. After the first accepted part the
    // live options can already include our own edits.
    for (const write of writes)
      await cx.emitNow(room, 'chcfg', () => {
        const live = check()
        if (write === writes[0]) unchanged(live)
        return write
      })
    return writes.length
  })
}

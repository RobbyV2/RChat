import type { ActionCtx, Args, Feedback, Target } from '../actions/types'
import { qualifiedId } from '../actions/registry'
import type { AccountSession } from '../client/session'
import type { Activity, Finish } from './capture'
import { type LogStep, stepPolicy } from './policy'
import type { Recorder } from './recorder'
import { HIDDEN } from './redact'
import type { LogActor, LogTarget, LogSpan } from './types'

// Pick only labels and object ids. In particular the text of a message, a URL, a draft and
// the arguments an expansion passes to another part of the app never become labels.
function targetOf(t: Target): LogTarget | undefined {
  const kind = t.kind
  switch (t.kind) {
    case 'channel':
      return { kind, label: '#' + t.channel.name, ref: { server: t.server, channel: t.channel.id } }
    case 'server':
      return { kind, label: t.server, ref: { server: t.server } }
    case 'member':
      return { kind, label: t.user.username, ref: t.server ? { server: t.server } : undefined }
    case 'dm':
      return { kind, label: t.dm.other.username, ref: { dm: t.dm.id } }
    case 'message':
      return { kind, label: 'Message', ref: { message: t.message.id } }
    case 'p2p_member':
      return { kind, label: t.m.name }
    case 'p2p_channel':
      return { kind, label: '#' + t.ch.name }
    case 'p2p_server':
      return { kind, label: t.v.name }
    default:
      return undefined
  }
}

function localArgs({ action, ctx, args }: Extract<Activity, { kind: 'action' }>) {
  const steps: LogStep[] = []
  // Retain undeclared arguments only while stripping echoes from the reply.
  // The recorder never emits them as arguments.
  const values: Args = { ...args }
  for (const step of action.args ?? []) {
    if (step.kind === 'confirm' || !Object.hasOwn(args, step.name)) continue
    const { kind, name } = step
    const value = args[name]
    const type = kind === 'text' ? (step.valueKind ?? kind) : kind
    let log = stepPolicy(type, step.log)
    if (type === 'number' && !/^-?\d+$/.test(value)) log = 'hide'
    let label: string | undefined
    if (log === 'keep' && kind === 'choice') {
      label = step.choices(ctx, '').find(c => c.value === value && !c.disabled)?.label
      if (!label) log = 'hide'
    }
    steps.push({ name, kind: type, log, label })
  }
  return { steps, args: values }
}

// Old servers did not mark transformed values. Drop their reply if an argument
// may have been echoed, and reject malformed offsets as a unit.
function validSpans(text: string, spans?: LogSpan[] | null) {
  if (!spans || spans.length > 1024 || text.length > 16_384) return false
  let end = 0
  for (const span of spans) {
    if (
      !Number.isInteger(span.start) ||
      !Number.isInteger(span.end) ||
      span.start < end ||
      span.end < span.start ||
      span.end > text.length
    )
      return false
    end = span.end
  }
  return true
}

function peerOf(event: Activity) {
  if (event.kind === 'press' || event.kind === 'notice') return event.peer
  if (event.kind !== 'action') return
  const { action, ctx } = event
  if (action.command) return action.command.peer
  if (action.scope === 'p2p' || ctx.target.kind.startsWith('p2p_')) return ctx.identity ?? null
}

function belongs(acct: AccountSession, ctx: ActionCtx) {
  return ctx.acct === acct && ctx.mark === acct.lifetime.sessionMark()
}

export function watchActivity(
  acct: AccountSession,
  log: Recorder,
  event: Activity,
  current: () => boolean,
  remember: (id: string, run: NonNullable<Feedback['undo']>) => NonNullable<Feedback['undo']>
): Finish | undefined {
  const { time, id: account } = acct
  const start = time.elapsed()
  const peer = peerOf(event)
  const identity = peer?.useP2p.getState().ik
  const valid = () =>
    current() &&
    (!peer ||
      (!!identity &&
        peer.owner === acct &&
        peer.isCurrent() &&
        acct.identities.get(peer.localId) === peer &&
        peer.useP2p.getState().ik === identity))
  if (peer === null || !valid()) return
  const actor: LogActor = identity ? { account, identity } : { account }
  const ms = () => Math.max(0, Math.round(time.elapsed() - start))
  const guest = !acct.store.getState().me || acct.store.getState().guest
  if (guest && (event.kind !== 'action' || event.action.group !== 'settings' || peer)) return

  switch (event.kind) {
    case 'action': {
      const { action, ctx } = event
      if (!belongs(acct, ctx) || action.egg) return
      const { id, title, secret, command } = action
      const target =
        secret || guest
          ? undefined
          : command
            ? { kind: 'server', label: command.server }
            : targetOf(ctx.target)
      const { steps, args } = secret || guest ? { steps: [], args: {} } : localArgs(event)
      return (outcome, reply) => {
        if (!valid()) return
        const feedback = typeof reply === 'object' ? reply : undefined
        let result = !secret && outcome !== 'cancelled' ? feedback : undefined
        if (
          command &&
          result &&
          steps.some(st => st.kind === 'text' || st.log === 'hide') &&
          (!validSpans(result.text, result.spans) || !result.spans?.length)
        )
          result = undefined
        const entry = log.action({
          actor,
          via: command ? 'server' : ctx.via,
          action: { id: qualifiedId(id), title, secret, steps, serverCommand: !!command },
          args,
          target,
          outcome,
          ms: ms(),
          result,
          spans: result?.spans,
        })
        const undo = result?.undo
        if (entry && undo && result)
          result.undo = remember(entry, () => {
            if (!valid()) throw new Error('The command is no longer available')
            return undo()
          })
      }
    }
    case 'press': {
      const target = {
        kind: 'server',
        label: peer ? (peer.useP2p.getState().servers[event.server]?.name ?? 'Room') : event.server,
      }
      return (outcome, feedback) => {
        const result = typeof feedback === 'object' ? feedback : undefined
        if (valid())
          log.action({
            actor,
            via: 'button',
            action: { id: 'core.component', title: 'Use message button' },
            target,
            outcome,
            ms: ms(),
            result,
            spans: result?.spans,
          })
      }
    }
    case 'api': {
      const { method, template, queryKeys } = event
      const keys = queryKeys.slice(0, 64).filter(k => /^[\w-]{1,64}$/.test(k))
      const path = template + (keys.length ? '?' + keys.map(k => k + '=').join('&') : '')
      return (_, status) => {
        if (valid() && typeof status === 'number')
          log.apiCall({ actor, method, path, status, ms: ms() })
      }
    }
    case 'notice': {
      const { kind, server, text, spans } = event.notice
      const target = server ? { kind: 'server', label: server } : undefined
      return () => {
        if (valid())
          log.notice({
            actor,
            title:
              kind === 'reminder'
                ? 'Reminder'
                : kind === 'security'
                  ? 'Security notice'
                  : 'Automation notice',
            target,
            // A reminder can contain the private note typed at its command step.
            text: kind === 'automation' && validSpans(text, spans) ? text : HIDDEN,
            spans: spans ?? [],
          })
      }
    }
  }
}

import {
  Hash,
  Link,
  Megaphone,
  MessagesSquare,
  Pencil,
  Pin,
  Reply,
  Send,
  Smile,
  Timer,
  UserPlus,
} from 'lucide-react'
import type { AccountSession } from './client/session'
import { MESSAGE_TIMER_OPTIONS, TIMER_RULE } from './disappearing'
import { validTimerSetting } from './message_timer'
import { looksLikeEmoji } from './emoji'
import type { HereRequest, HereResult } from './here_request'
import type { PlaceTarget } from './message_links'
import { hasInviteCode, INVITE_POST_TEXT } from './p2p/flows'
import { loaded } from './perms'
import { channelSettings } from './place/channel_settings'
import { channels } from './place/channels'
import type { ComposerList } from './place/composer'
import { featureAt, isUnsupported } from './place/feature'
import { changeHere, hereAt, jumpHere, sendHere, type HereAt, type HereRow } from './place/here'
import { invites } from './place/invites'
import { publishIn } from './place/following'
import { inDm } from './place/place'
import { canAddEmoji, reacted, FULL_TITLE } from './reactions'
import { charCount, SLOWMODE_MAX } from './rules'
import { slowModeRefusal } from './slowmode'

type Field = NonNullable<HereRequest['field']>
type Check = ReturnType<HereRequest['inspect']>
type Submit = (at: HereAt, row: HereRow | null, value: string) => Promise<HereResult>

const CANT_SEND = "You can't send messages here"
const GONE = "That's no longer available here"

interface Command {
  id: string
  title: string
  icon: HereRequest['icon']
  submit: string
  field?: Field
  target?: HereRow | null
  place?: PlaceTarget
  sends?: boolean
  allowed: (at: HereAt, row: HereRow | null) => boolean
  check?: (value: string, at: HereAt, row: HereRow | null) => string | null
  run: Submit
}

const nonempty = (field: Field | undefined, value: string) => {
  if (!field) return null
  if (!field.allowEmpty && !value.trim()) return 'Enter ' + field.label.toLowerCase()
  return field.max !== undefined && charCount(value) > field.max
    ? 'Use at most ' + field.max + ' characters'
    : null
}

const bound = (account: AccountSession, origin: HereAt, command: Command): HereRequest | null => {
  const target = command.target ?? null
  if (!command.allowed(origin, target)) return null
  const mark = account.lifetime.sessionMark()
  const current = () => {
    if (account.lifetime.sessionMark() !== mark) return null
    const at = hereAt(account, null, origin.kind)
    if (!at || at.place !== origin.place || at.key !== origin.key) return null
    const row = target ? (at.list?.messages.find(r => r.id === target.id) ?? null) : null
    return (!target || row) && command.allowed(at, row) ? { at, row } : null
  }
  const check = (now: ReturnType<typeof current>, value: string): Check => {
    if (!now) return { problem: command.sends ? CANT_SEND : GONE, unavailable: true }
    const { at, row } = now
    const state = at.composer.state.get()
    const until =
      command.sends && state.slowUntil > account.time.now() ? state.slowUntil : undefined
    const options = command.field?.choices
    const problem =
      (options && !options.some(c => c.value === value)
        ? 'Choose an option from the list'
        : null) ??
      nonempty(command.field, value) ??
      command.check?.(value, at, row) ??
      (command.sends && at.composer.oversize(value) ? 'The message is too long' : null)
    const confirm =
      command.sends && !at.identity && hasInviteCode(value) ? INVITE_POST_TEXT : undefined
    return { problem, until, confirm }
  }
  return {
    id: 'here_' + command.id,
    key: JSON.stringify([account.id, origin.identity?.localId, origin.key, command.id, target?.id]),
    title: command.title,
    icon: command.icon,
    place: command.place ?? origin.target,
    field: command.field,
    submitLabel: command.submit,
    inspect: value => check(current(), value),
    run: async (value, confirmed = false) => {
      const now = current()
      const result = check(now, value)
      const slow = slowModeRefusal(result.until ?? 0, account.time.now())
      if (slow) throw slow
      if (!now || result.problem) throw new Error(result.problem ?? GONE)
      if (result.confirm && !confirmed) throw new Error(result.confirm)
      return account.lifetime.live(command.run(now.at, now.row, value))
    },
  }
}

function chatCommands(at: HereAt): Command[] {
  if (!at.list) return []
  const text: Field = { kind: 'message', label: 'Message', max: at.composer.state.get().max }
  const send = async (fresh: HereAt, body: string, reply: HereRow | null, root: string | null) => {
    const id = await sendHere(fresh, body, reply, root)
    return { message: 'Sent in', jump: jumpHere(fresh, id, root) }
  }
  const commands: Command[] = [
    {
      id: 'send',
      title: 'Send a message here',
      icon: Send,
      submit: 'Send',
      field: text,
      sends: true,
      allowed: fresh => fresh.writing,
      run: (fresh, _row, value) => send(fresh, value, null, fresh.list!.root),
    },
  ]
  const { scoped, list } = at
  if (at.missingFocus || (inDm(at.place) && !scoped)) return commands
  const last = scoped ?? (list.tail ? list.messages.at(-1) : null)
  if (!last) return commands
  const own =
    scoped ?? (list.tail && list.messages.findLast(r => r.id !== list.root && at.flags(r).canEdit))
  const which = scoped ? 'this message' : 'the last message'
  if (at.channel && at.flags(last).canPublish) {
    const on = last.message.published_at == null
    commands.push({
      id: on ? 'publish' : 'unpublish',
      title: (on ? 'Publish ' : 'Unpublish ') + which,
      icon: Megaphone,
      submit: on ? 'Publish' : 'Unpublish',
      target: last,
      allowed: (fresh, row) =>
        !!fresh.channel &&
        !!row &&
        !!fresh.flags(row).canPublish &&
        (row.message.published_at == null) === on,
      run: async (fresh, row) => {
        publishIn(fresh.place, fresh.channel!, row!.id, on)
        return { message: '', opened: true }
      },
    })
  }
  const after = (fresh: HereAt, row: HereRow, message: string) => ({
    message,
    jump: jumpHere(fresh, row.id, fresh.list!.root),
  })
  commands.push({
    id: 'reply',
    title: 'Reply to ' + which,
    icon: Reply,
    submit: 'Send reply',
    field: text,
    target: last,
    sends: true,
    allowed: (fresh, row) => !!row && fresh.writing && fresh.flags(row).canReply,
    run: (fresh, row, value) => send(fresh, value, row, fresh.list!.root),
  })
  if (own)
    commands.push({
      id: 'edit',
      title: scoped ? 'Edit this message' : 'Edit my last message',
      icon: Pencil,
      submit: 'Save changes',
      field: { ...text, initial: own.message.content },
      target: own,
      allowed: (fresh, row) =>
        !!row &&
        (fresh.writing || fresh.composer.gate.get().then?.kind === 'memberPostsOff') &&
        !fresh.guest &&
        fresh.flags(row).canEdit,
      check: (value, fresh) => (fresh.composer.oversize(value) ? 'The message is too long' : null),
      run: async (fresh, row, value) => {
        await changeHere(fresh, row!, 'edit', value)
        return after(fresh, row!, 'Edited in')
      },
    })
  commands.push(
    {
      id: 'react',
      title: 'React to ' + which,
      icon: Smile,
      submit: 'React',
      field: { kind: 'emoji', label: 'Emoji' },
      target: last,
      allowed: (fresh, row) => !!row && !fresh.guest && fresh.flags(row).canReact,
      check: (value, _fresh, row) =>
        !looksLikeEmoji(value.trim())
          ? 'Choose an emoji'
          : reacted(row!.message, value.trim())
            ? 'You already reacted with this emoji'
            : !canAddEmoji(row!.message, value.trim())
              ? FULL_TITLE
              : null,
      run: async (fresh, row, value) => {
        await changeHere(fresh, row!, 'react', value.trim())
        return after(fresh, row!, 'Reacted in')
      },
    },
    {
      id: 'pin',
      title: 'Pin ' + which,
      icon: Pin,
      submit: 'Pin message',
      target: last,
      allowed: (fresh, row) =>
        !!row && !fresh.guest && !row.message.pinned_at && fresh.flags(row).canPin,
      run: async (fresh, row) => {
        await changeHere(fresh, row!, 'pin', '')
        return after(fresh, row!, 'Pinned in')
      },
    },
    {
      id: 'thread',
      title: 'Start a thread',
      icon: MessagesSquare,
      submit: 'Start thread',
      field: text,
      target: last,
      sends: true,
      allowed: (fresh, row) =>
        !!row &&
        fresh.writing &&
        !row.message.reply_count &&
        !!fresh.flags(row).thread &&
        fresh.flags(row).thread !== 'View thread',
      run: (fresh, row, value) => send(fresh, value, null, row!.id),
    }
  )
  return commands
}

function serverCommands(at: HereAt): Command[] {
  const { place, channel } = at
  if (inDm(place) || place.account.store.getState().guest || !place.account.store.getState().me)
    return []
  const settings = featureAt(channelSettings, place)
  const links = featureAt(invites, place)
  const nav = featureAt(channels, place)
  if (isUnsupported(settings) || isUnsupported(links) || isUnsupported(nav)) return []
  const configured = settings.state.get()
  const current = () => settings.state.get().rows.find(c => c.key === channel)
  const canAct = () => {
    const { me, guest } = place.account.store.getState()
    return (
      !!me &&
      !guest &&
      (place.kind === 'p2pRoom' ||
        me.is_site_admin ||
        me.servers.some(s => s.name === place.server))
    )
  }
  const mayManage = () => canAct() && settings.state.get().canManage
  const mayInvite = () => {
    const state = links.state.get()
    return canAct() && !state.blocked && !state.paused
  }
  const server: PlaceTarget =
    place.kind === 'hostedServer'
      ? { kind: 'server', server: place.server }
      : { kind: 'peer', room: place.room, ch: null, event: null }
  const commands: Command[] = []
  const room = current()
  if (room && channel !== null) {
    const where: PlaceTarget =
      place.kind === 'hostedServer'
        ? { kind: 'channel', server: place.server, channelId: Number(channel) }
        : { ...server, kind: 'peer', room: place.room, ch: channel, event: null }
    commands.push(
      {
        id: 'topic',
        title: 'Set the topic',
        icon: Pencil,
        submit: 'Save topic',
        place: where,
        field: {
          kind: 'text',
          label: 'Topic',
          max: configured.topicMax,
          initial: room.topic,
          allowEmpty: true,
        },
        allowed: () => mayManage() && !!current(),
        run: async (_fresh, _row, value) => {
          const problem = await settings.setTopic(channel, value)
          if (problem) throw new Error(problem)
          return { message: 'Topic saved in' }
        },
      },
      {
        id: 'slowmode',
        title: 'Set slow mode',
        icon: Timer,
        submit: 'Save slow mode',
        place: where,
        field: { kind: 'number', label: 'Seconds', initial: String(room.slow) },
        allowed: () => mayManage() && current()?.kind === 'text' && settings.state.get().slowmode,
        check: value =>
          /^\d+$/.test(value.trim()) && Number(value) <= SLOWMODE_MAX
            ? null
            : 'Enter 0 to ' + SLOWMODE_MAX + ' seconds',
        run: async (_fresh, _row, value) => {
          await settings.setSlowmode(channel, Number(value), true)
          return { message: 'Slow mode saved in' }
        },
      },
      {
        id: 'disappearing',
        title: 'Set disappearing messages',
        icon: Timer,
        submit: 'Save timer',
        place: where,
        field: {
          label: 'Messages in this channel',
          choices: MESSAGE_TIMER_OPTIONS,
          hint: TIMER_RULE,
          initial: String(room.disappearSeconds),
        },
        allowed: () => mayManage() && current()?.kind === 'text',
        run: async (_fresh, _row, value) => {
          const seconds = Number(value)
          if (!validTimerSetting(seconds)) throw new Error('Choose a message timer')
          const problem = await settings.setTimer(channel, seconds)
          if (problem) throw new Error(problem)
          return { message: 'Timer saved in' }
        },
      },
      {
        id: 'invite',
        title: 'Create an invite',
        icon: Link,
        submit: 'Create invite',
        place: where,
        allowed: mayInvite,
        field: { label: 'Invite label', max: links.state.get().labelMax, allowEmpty: true },
        run: async (_fresh, _row, value) => {
          const st = links.state.get()
          const result = await links.create({
            ms: st.lifetimes[st.defaultLifetime]?.ms ?? null,
            uses: null,
            channel,
            label: value,
          })
          if ('error' in result) throw new Error(result.error)
          return {
            message: 'Invite created for',
            share: result.made.kind === 'link' ? result.made.url : result.made.text,
          }
        },
      }
    )
  }
  commands.push(
    {
      id: 'channel',
      title: 'Create a channel',
      icon: Hash,
      submit: 'Create channel',
      place: server,
      field: { label: 'Channel name', max: configured.nameMax },
      allowed: mayManage,
      run: async (_fresh, _row, value) => {
        await settings.create(value.trim(), 'text', true)
        return { message: 'Channel created in' }
      },
    },
    {
      id: 'people',
      title: 'Invite people',
      icon: UserPlus,
      submit: 'Choose people',
      place: server,
      allowed: mayInvite,
      run: async () => {
        nav.invite()
        return { message: '', opened: true }
      },
    }
  )
  return commands
}

export function hereRequests(
  account: AccountSession,
  focused: string | null = null,
  list?: ComposerList
): HereRequest[] {
  if (!loaded()) return []
  const at = hereAt(account, focused, list)
  if (!at) return []
  return [...chatCommands(at), ...serverCommands(at)].flatMap(command => {
    const request = bound(account, at, command)
    return request ? [request] : []
  })
}

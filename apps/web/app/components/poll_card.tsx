'use client'

import { useAccount } from '../lib/client/react'

import { createContext, useContext, useEffect, useMemo, useRef, useState } from 'react'
import {
  ChartColumn,
  Check,
  ChevronDown,
  ChevronUp,
  EyeOff,
  Lock,
  LockOpen,
  Plus,
  Smile,
  Trophy,
  X,
} from 'lucide-react'
import { useChat } from '../lib/place/use_chat'
import { plural } from '../lib/bytes'
import { useLive } from '../lib/place/react'
import { hostedPoll, type PollOps } from '../lib/place/polls'
import {
  KIND_HINTS,
  KIND_LABELS,
  POLL_OPTIONS_MAX,
  POLL_OPTION_MAX,
  ballotReady,
  countOf,
  hiddenHint,
  moveRank,
  optionLabel,
  percent,
  pollClosed,
  runoffRows,
  sameBallot,
  timeLeft,
  toggleChoice,
  toggleRank,
  votersLabel,
  votersShown,
  writtenKind,
} from '../lib/polls'
import { useStore } from '../lib/store'
import type { Message, Poll, PollVoter } from '../lib/types'
import { EmojiPicker } from './emoji_picker'
import { Button, IconButton, LinkButton, Tab, Chip, PollChoice, TextField } from './controls'
import { useRadioKeys } from './choice_keys'
import { Dialog, FieldError, Masked, Sentinel } from './ui'
import { ShownAvatar, ShownName, useViewServer } from './shown_user'
import { MessageTime } from './timestamp'
import { Row, Stack, Surface } from './layout'
import { time } from '../lib/platform/time'
import { badgeLabelLook, pollOptionLook } from '../lib/controls'
import { notAName } from '../lib/names'

const nowSec = () => Math.floor(time().now() / 1000)

// Seconds now, ticking every 30 seconds while `on`.
function useNow(deadline: number | null) {
  const [now, setNow] = useState(nowSec)
  useEffect(() => {
    if (deadline === null) return
    const update = () => setNow(nowSec())
    const t = time().every(30_000, update)
    const at = time().after(Math.max(0, deadline * 1000 - time().now()), update)
    return () => {
      t()
      at()
    }
  }, [deadline])
  return now
}

// Whether the question and the options are your own text: options only when nobody else could
// add any.
const OwnPoll = createContext({ question: false, options: false })

const ownPoll = (m: Message, me: string | null | undefined) => {
  const own = !m.webhook && !!me && m.author.username === me
  return { question: own, options: own && !m.poll?.allow_add }
}

function PollText({ text, option = false }: { text: string; option?: boolean }) {
  const own = useContext(OwnPoll)
  return <Masked text={text} own={option ? own.options : own.question} />
}

function Bar({ share, mine, lead }: { share: number; mine: boolean; lead: boolean }) {
  return (
    <span
      aria-hidden
      className={`absolute inset-y-0 left-0 rounded-xl transition-width duration-300 ${
        mine
          ? 'bg-primary-container'
          : lead
            ? 'bg-secondary-container'
            : 'bg-surface-container-highest'
      }`}
      style={{ width: `${share}%` }}
    />
  )
}

function Mark({ on, square }: { on: boolean; square: boolean }) {
  return (
    <span
      aria-hidden
      className={`relative flex size-4 shrink-0 items-center justify-center border-2 ${
        square ? 'rounded-sm' : 'rounded-full'
      } ${on ? 'border-primary bg-primary text-on-primary' : 'border-outline'}`}
    >
      {on && <Check size={11} strokeWidth={3} />}
    </span>
  )
}

function ChoiceList({
  poll,
  picked,
  onPick,
  live,
}: {
  poll: Poll
  picked: number[]
  onPick: ((id: number) => void) | null
  live: boolean
}) {
  const r = poll.results
  const total = poll.voters
  const winner = poll.closed ? (r?.winner ?? null) : null
  const ranked = poll.kind === 'ranked'
  return (
    <Stack as="ul" gap="xs">
      {poll.options.map(o => {
        const count = countOf(poll, o.id)
        const share = r ? percent(count, total) : 0
        const mine = !!poll.mine?.includes(o.id)
        const sel = picked.includes(o.id)
        const rank = ranked ? picked.indexOf(o.id) + 1 : 0
        const body = (
          <>
            {r && <Bar share={share} mine={mine} lead={winner === o.id} />}
            <Row as="span" gap="sm" place="relative flex-1">
              {live &&
                (ranked ? (
                  <span
                    aria-hidden
                    className={`flex size-5 shrink-0 items-center justify-center rounded-full text-xs leading-none font-medium tabular-nums ${
                      rank ? 'bg-primary text-on-primary' : 'border-2 border-outline'
                    }`}
                  >
                    {rank > 0 && <span className={badgeLabelLook}>{rank}</span>}
                  </span>
                ) : (
                  <Mark on={sel} square={poll.kind === 'multiple'} />
                ))}
              <span className="min-w-0 flex-1 break-words">
                <PollText text={optionLabel(o)} option />
              </span>
              {winner === o.id && (
                <Trophy size={14} className="shrink-0 text-primary" aria-label="Winner" />
              )}
              {mine &&
                !live &&
                (ranked ? (
                  <span
                    className="shrink-0 text-xs font-medium text-primary tabular-nums"
                    aria-label={`Your choice ${(poll.mine?.indexOf(o.id) ?? 0) + 1}`}
                  >
                    #{(poll.mine?.indexOf(o.id) ?? 0) + 1}
                  </span>
                ) : (
                  <Check size={14} className="shrink-0 text-primary" aria-label="Your vote" />
                ))}
            </Row>
            {r && (
              <span className="relative shrink-0 text-xs text-on-surface-variant tabular-nums">
                {ranked ? `${count} first` : `${share}% · ${count}`}
              </span>
            )}
          </>
        )
        const cls = `${pollOptionLook} ${sel && live ? 'edge-primary' : 'edge-outline-variant'}`
        return (
          <Row as="li" key={o.id} gap="2xs">
            {onPick ? (
              <PollChoice data-poll-option={o.id} onClick={() => onPick(o.id)} chosen={sel}>
                {body}
              </PollChoice>
            ) : (
              <div data-poll-option={o.id} className={cls}>
                {body}
              </div>
            )}
          </Row>
        )
      })}
    </Stack>
  )
}

function RankOrder({
  poll,
  order,
  onMove,
}: {
  poll: Poll
  order: number[]
  onMove: (id: number, by: -1 | 1) => void
}) {
  if (order.length < 2) return null
  return (
    <Surface as="ol" pad="sm" gap="2xs" tone="high" radius="lg" text="sm">
      {order.map((id, i) => {
        const o = poll.options.find(x => x.id === id)
        if (!o) return null
        return (
          <Row as="li" key={id} gap="sm">
            <span className="w-5 shrink-0 text-center text-xs font-medium text-primary tabular-nums">
              {i + 1}
            </span>
            <span className="min-w-0 flex-1 truncate">
              <PollText text={optionLabel(o)} option />
            </span>
            <IconButton
              icon={ChevronUp}
              label={notAName(`Move ${o.text} up`)}
              tooltip="Move up"
              size="sm"
              disabled={i === 0}
              onClick={() => onMove(id, -1)}
            />
            <IconButton
              icon={ChevronDown}
              label={notAName(`Move ${o.text} down`)}
              tooltip="Move down"
              size="sm"
              disabled={i === order.length - 1}
              onClick={() => onMove(id, 1)}
            />
          </Row>
        )
      })}
    </Surface>
  )
}

function Rounds({ poll }: { poll: Poll }) {
  const rounds = runoffRows(poll)
  return (
    <Stack data-poll-rounds gap="md">
      {rounds.map(round => (
        <Stack key={round.n} gap="2xs">
          <p className="text-xs font-medium text-on-surface-variant">
            Round {round.n}
            {round.exhausted > 0 && ` · ${round.exhausted} without a choice left`}
          </p>
          <Stack as="ul" gap="2xs">
            {round.rows.map(row =>
              row.option ? (
                <Surface
                  key={row.option.id}
                  as="li"
                  row
                  pad="sm"
                  inset="chip"
                  gap="sm"
                  tone="plain"
                  radius="md"
                  text="xs"
                  look={
                    round.eliminated === row.option.id ? 'text-on-surface-variant line-through' : ''
                  }
                  place="relative overflow-hidden"
                >
                  <Bar
                    share={row.share}
                    mine={false}
                    lead={round.eliminated === null && poll.results?.winner === row.option.id}
                  />
                  <span className="relative min-w-0 flex-1 truncate">
                    <PollText text={optionLabel(row.option)} option />
                  </span>
                  <span className="relative shrink-0 tabular-nums">
                    {row.count} · {row.share}%
                  </span>
                </Surface>
              ) : null
            )}
          </Stack>
        </Stack>
      ))}
    </Stack>
  )
}

function RunoffSummary({ poll, closed }: { poll: Poll; closed: boolean }) {
  const r = poll.results
  const winner = poll.options.find(o => o.id === r?.winner)
  if (!r || !winner) return null
  const n = r.rounds.length
  return (
    <Row as="p" gap="xs" text="xs" ink="strong">
      <Trophy size={12} className="shrink-0 text-primary" />
      <span className="min-w-0 break-words">
        <span className="font-medium">
          <PollText text={optionLabel(winner)} option />
        </span>{' '}
        {closed ? 'won' : 'leads'} after {n} {n === 1 ? 'round' : 'rounds'}
      </span>
    </Row>
  )
}

function Rating({
  poll,
  picked,
  onPick,
}: {
  poll: Poll
  picked: number[]
  onPick: ((v: number) => void) | null
}) {
  const scale = poll.scale ?? 5
  const r = poll.results
  const top = Math.max(1, ...(r?.distribution ?? [0]))
  const scores = Array.from({ length: scale }, (_, i) => ({ value: i + 1 }))
  const keys = useRadioKeys(scores, picked[0])
  return (
    <Stack gap="md">
      {onPick && (
        <Row role="radiogroup" aria-label="Score" gap="xs" align="stretch" wrap {...keys.group}>
          {scores.map(({ value: v }, index) => {
            const on = picked[0] === v
            return (
              <Chip
                key={v}
                {...keys.item(index)}
                data-poll-score={v}
                onClick={() => onPick(v)}
                as="radio"
                on={on}
              >
                {v}
              </Chip>
            )
          })}
        </Row>
      )}
      {r && (
        <Row gap="md" align="end">
          <div className="shrink-0">
            <p className="text-2xl font-medium tabular-nums" data-poll-average>
              {r.average === null ? '-' : r.average.toFixed(1)}
            </p>
            <p className="text-xs text-on-surface-variant">average of {scale}</p>
          </div>
          <Row aria-label="Scores" gap="2xs" align="end" look="h-16" place="min-w-0 flex-1">
            {r.distribution.map((n, i) => (
              <Stack key={i} gap="3xs" align="center" place="flex-1">
                <div
                  title={`${i + 1}: ${n}`}
                  className={`w-full rounded-t-md ${
                    poll.mine?.[0] === i + 1 ? 'bg-primary' : 'bg-secondary-container'
                  }`}
                  style={{ height: `${Math.max(4, (n / top) * 48)}px` }}
                />
                <span className="text-3xs text-on-surface-variant tabular-nums">{i + 1}</span>
              </Stack>
            ))}
          </Row>
        </Row>
      )}
    </Stack>
  )
}

function AddOption({ add, onDone }: { add: PollOps['add']; onDone: () => void }) {
  const [text, setText] = useState('')
  const [emoji, setEmoji] = useState<string | null>(null)
  const [picker, setPicker] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const emojiRef = useRef<HTMLButtonElement>(null)
  const submit = async () => {
    if (!text.trim() || busy) return
    setBusy(true)
    const err = await add(text.trim(), emoji)
    setBusy(false)
    if (err) setError(err)
    else onDone()
  }
  return (
    <Stack gap="md">
      <Row gap="xs">
        <IconButton
          ref={emojiRef}
          onClick={() => setPicker(true)}
          {...(emoji ? { glyph: emoji } : { icon: Smile })}
          label={emoji ? 'Change emoji' : 'Add an emoji'}
        />
        <TextField
          autoFocus
          value={text}
          maxLength={POLL_OPTION_MAX}
          onChange={e => {
            setText(e.target.value)
            setError(null)
          }}
          onKeyDown={e => {
            if (e.key === 'Enter') void submit()
            if (e.key === 'Escape') onDone()
          }}
          placeholder="New option"
          label="New option"
          labelShown={false}
        />
        <Button onClick={() => void submit()} disabled={!text.trim() || busy}>
          Add
        </Button>
        <IconButton icon={X} label="Cancel" onClick={onDone} />
      </Row>
      <FieldError message={error} />
      {picker && (
        <EmojiPicker
          anchor={emojiRef.current}
          onPick={e => {
            setEmoji(e)
            setPicker(false)
          }}
          onClose={() => setPicker(false)}
        />
      )}
    </Stack>
  )
}

export function PollVotersDialog() {
  const account = useAccount()
  const dialog = useStore(s => (s.activeDialog?.kind === 'poll_voters' ? s.activeDialog : null))
  const closeDialog = useStore(s => s.closeDialog)
  if (!dialog) return null
  return (
    <PollVoters
      key={dialog.message.id}
      m={dialog.message}
      source={dialog.source ?? hostedPoll(account, dialog.message)}
      onClose={closeDialog}
    />
  )
}

export function VoterRow({ v, peer = false }: { v: PollVoter; peer?: boolean }) {
  const here = useViewServer()
  const server = peer ? null : here
  return (
    <Row as="li" gap="md">
      <ShownAvatar user={v.user} server={server} size={28} />
      <ShownName user={v.user} server={server} look="min-w-0 flex-1 truncate text-sm" />
      <MessageTime ts={v.voted_at} className="shrink-0 text-xs text-on-surface-variant" />
    </Row>
  )
}

function VoterList({
  read,
  option,
  peer,
  remote,
}: {
  read: PollOps['voters']
  option: number | null
  peer: boolean
  remote?: boolean
}) {
  const [list, setList] = useState<PollVoter[]>([])
  const [next, setNext] = useState<string | null>(null)
  const [more, setMore] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const loading = useRef(false)
  const load = async () => {
    if (loading.current || !more) return
    loading.current = true
    try {
      const page = await read(option, next)
      setList(cur => [
        ...cur,
        ...page.items.filter(v => !cur.some(c => c.user.username === v.user.username)),
      ])
      setNext(page.next)
      setMore(page.next !== null)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      loading.current = false
    }
  }
  return (
    <>
      <FieldError message={error} />
      <Stack as="ul" gap="none" data-poll-voters>
        {list.map(v =>
          remote ? (
            <Row key={v.user.username} as="li" gap="md">
              <bdi className="min-w-0 flex-1 wrap-anywhere text-sm">{v.user.username}</bdi>
              <MessageTime ts={v.voted_at} className="shrink-0 text-xs text-on-surface-variant" />
            </Row>
          ) : (
            <VoterRow key={v.user.username} v={v} peer={peer} />
          )
        )}
      </Stack>
      {!error && !more && list.length === 0 && (
        <p className="text-center text-sm text-on-surface-variant">No votes yet</p>
      )}
      {more && !error && <Sentinel onVisible={() => void load()} />}
    </>
  )
}

function PollVoters({ m, source, onClose }: { m: Message; source: PollOps; onClose: () => void }) {
  const poll = source.at(nowSec())
  const me = source.me
  const [option, setOption] = useState<number | null>(null)
  const readable = useLive(source.readable)
  if (!readable || !poll)
    return (
      <Dialog title="Votes" onClose={onClose} full>
        <FieldError message="Votes are unavailable" />
      </Dialog>
    )
  const scores =
    poll.kind === 'rating' ? Array.from({ length: poll.scale ?? 5 }, (_, i) => i + 1) : []
  const chips: { key: number | null; label: string }[] = [
    { key: null, label: 'All' },
    ...(poll.kind === 'rating'
      ? scores.map(v => ({ key: v, label: String(v) }))
      : poll.options.map(o => ({ key: o.id, label: optionLabel(o) }))),
  ]
  return (
    <OwnPoll.Provider value={ownPoll(m, me)}>
      <Dialog title="Votes" onClose={onClose} full>
        <Stack gap="md">
          <p className="text-sm break-words text-on-surface-variant">
            <PollText text={poll.question} />
          </p>
          <Row role="tablist" aria-label="Filter by option" gap="xs" align="stretch" wrap>
            {chips.map(c => (
              <Tab
                key={c.key ?? 'all'}
                selected={option === c.key}
                onClick={() => setOption(c.key)}
                place="max-w-full"
              >
                <span className="truncate">
                  <PollText text={c.label} option />
                </span>
              </Tab>
            ))}
          </Row>
          {poll.kind === 'ranked' && option !== null && (
            <p className="text-xs text-on-surface-variant">Voters who ranked it first</p>
          )}
          <VoterList
            key={option ?? 'all'}
            read={source.voters}
            option={option}
            peer={source.peer}
            remote={source.remote}
          />
        </Stack>
      </Dialog>
    </OwnPoll.Provider>
  )
}

// The poll of a poll message, or the frozen copy on a forward. `canVote` is the right to react
// there; the server decides again.
export function PollCard({
  m,
  canVote = false,
  event,
  source,
}: {
  m: Message
  canVote?: boolean
  event?: string
  source?: PollOps
}) {
  const chat = useChat()
  const ops = useMemo(() => source ?? chat.poll(m, event), [chat, m, event, source])
  const now = useNow(m.poll && !m.poll.closed && !m.poll.snapshot ? m.poll.closes_at : null)
  const poll = ops.at(now)
  const self = useLive(chat.self)
  const me = source ? source.me : self
  const manage = useLive(ops.manage)
  const canReopen = useLive(ops.reopen)
  const openDialog = useStore(s => s.openDialog)
  const [error, setError] = useState<string | null>(null)
  const [picked, setPicked] = useState<number[]>(poll?.mine ?? [])
  const [editing, setEditing] = useState(false)
  const [adding, setAdding] = useState(false)
  const [rounds, setRounds] = useState(false)
  const [busy, setBusy] = useState(false)
  const mineKey = ops.optionsKey + ':' + (poll?.mine?.join(',') ?? '')
  const [seenMine, setSeenMine] = useState(mineKey)
  if (seenMine !== mineKey) {
    setSeenMine(mineKey)
    setPicked(poll?.mine ?? [])
    setEditing(false)
  }
  if (!poll) return null
  const static_ = !!poll.snapshot
  const closed = static_ ? poll.closed : pollClosed(poll, now)
  const voted = !!poll.mine?.length
  const live =
    !static_ &&
    !closed &&
    canVote &&
    (!voted || editing || (poll.kind === 'rating' && poll.allow_change))
  const choosing = live && poll.kind !== 'rating'
  const left = closed ? null : timeLeft(poll.closes_at, now)
  const ready = ballotReady(poll, picked) && !sameBallot(poll.mine, picked)
  const submit = async (ballot = picked) => {
    if (busy) return
    setBusy(true)
    const err = await ops.vote(ballot)
    setError(err)
    setBusy(false)
    if (!err) setEditing(false)
  }
  const pick = (id: number) =>
    setPicked(cur => (poll.kind === 'ranked' ? toggleRank(cur, id) : toggleChoice(cur, id, poll)))
  const hint =
    poll.kind === 'multiple'
      ? poll.min_choices === poll.max_choices
        ? `Pick ${poll.min_choices}`
        : `Pick ${poll.min_choices} to ${poll.max_choices}`
      : KIND_HINTS[poll.kind]
  const canAdd =
    !static_ &&
    !closed &&
    canVote &&
    writtenKind(poll.kind) &&
    poll.options.length < POLL_OPTIONS_MAX &&
    (poll.allow_add || (!ops.peer && m.author.username === me))
  return (
    <OwnPoll.Provider value={ownPoll(m, me)}>
      <Surface
        data-poll={m.id}
        pad="md"
        gap="sm"
        tone="base"
        border
        look="msg-part"
        place="max-w-120 min-w-0"
      >
        <Row gap="sm" wrap lineGap="3xs" text="xs" ink="muted">
          <Row as="span" gap="2xs" ink="primary" look="font-medium">
            <ChartColumn size={14} />
            {KIND_LABELS[poll.kind]}
          </Row>
          {poll.anonymous && (
            <Row as="span" gap="2xs">
              <EyeOff size={12} />
              Anonymous
            </Row>
          )}
          {static_ && <span>Snapshot</span>}
          <span className="ml-auto" data-poll-status>
            {closed ? 'Closed' : static_ ? null : (left ?? 'Open')}
          </span>
        </Row>
        <p className="text-base font-medium break-words text-on-surface">
          <PollText text={poll.question} />
        </p>
        {live && <p className="text-xs text-on-surface-variant">{hint}</p>}
        {poll.kind === 'rating' ? (
          <Rating
            poll={poll}
            picked={picked}
            onPick={
              live
                ? v => {
                    setPicked([v])
                    void submit([v])
                  }
                : null
            }
          />
        ) : (
          <ChoiceList poll={poll} picked={picked} onPick={choosing ? pick : null} live={choosing} />
        )}
        {choosing && poll.kind === 'ranked' && (
          <RankOrder
            poll={poll}
            order={picked}
            onMove={(id, by) => setPicked(cur => moveRank(cur, id, by))}
          />
        )}
        {poll.results === null && (
          <Row as="p" gap="xs" text="xs" ink="muted">
            <EyeOff size={12} />
            {hiddenHint(poll)}
            {ops.peer && !static_ && ' Participants’ devices receive the ballots.'}
          </Row>
        )}
        {poll.kind === 'ranked' && poll.results && poll.results.rounds.length > 0 && (
          <>
            <RunoffSummary poll={poll} closed={closed} />
            <span className="block text-xs">
              <LinkButton aria-expanded={rounds} onClick={() => setRounds(r => !r)}>
                {rounds ? <ChevronUp size={14} /> : <ChevronDown size={14} />}
                {rounds ? 'Hide rounds' : `Show ${plural(poll.results.rounds.length, 'round')}`}
              </LinkButton>
            </span>
            {rounds && <Rounds poll={poll} />}
          </>
        )}
        <FieldError message={error} />
        {adding && <AddOption add={ops.add} onDone={() => setAdding(false)} />}
        <Row gap="md" lineGap="2xs" wrap text="xs" ink="muted">
          <span data-poll-voters-count className="tabular-nums">
            {votersLabel(poll.voters)}
          </span>
          {votersShown(poll) && (
            <LinkButton
              onClick={() => openDialog({ kind: 'poll_voters', message: m, source: ops })}
            >
              View votes
            </LinkButton>
          )}
          {!static_ &&
            !closed &&
            canVote &&
            voted &&
            poll.allow_change &&
            poll.kind !== 'rating' && (
              <LinkButton onClick={() => setEditing(e => !e)}>
                {editing ? 'Cancel' : 'Change vote'}
              </LinkButton>
            )}
          {!static_ && !closed && canVote && voted && poll.allow_change && (
            <LinkButton onClick={() => void ops.retract().then(setError)}>Remove vote</LinkButton>
          )}
          {canAdd && !adding && (
            <LinkButton onClick={() => setAdding(true)}>
              <Plus size={12} />
              Add option
            </LinkButton>
          )}
          {manage && !static_ && (!closed || canReopen) && (
            <LinkButton onClick={() => void ops.setOpen(closed).then(setError)}>
              {closed ? <LockOpen size={12} /> : <Lock size={12} />}
              {closed ? 'Reopen' : 'Close poll'}
            </LinkButton>
          )}
          {choosing && (
            <Button
              variant="filled"
              size="md"
              data-poll-submit
              disabled={!ready || busy}
              onClick={() => void submit()}
              place="ml-auto"
            >
              {voted ? 'Update vote' : 'Vote'}
            </Button>
          )}
        </Row>
      </Surface>
    </OwnPoll.Provider>
  )
}

'use client'

import { useRef, useState, type ReactNode } from 'react'
import { Plus, Smile, Trash2 } from 'lucide-react'
import {
  DURATION_PRESETS,
  KIND_LABELS,
  POLL_DURATION_MAX,
  POLL_OPTIONS_MAX,
  POLL_OPTION_MAX,
  POLL_QUESTION_MAX,
  RESULTS_LABELS,
  draftError,
  draftRequest,
  emptyDraft,
  writtenKind,
  type PollDraft,
} from '../lib/polls'
import { dmPollSealed, pollStop, pollTargetSwitches, type PollTarget } from '../lib/polls_store'
import { SEALED_POLL_PRIVACY } from '../lib/e2ee/polls'
import { useAccount } from '../lib/client/react'
import { useStore } from '../lib/store'
import type { PollKind, ShowResults } from '../lib/types'
import type { PollReq } from '../lib/api'
import { useLive } from '../lib/place/react'
import { composeAt } from '../lib/place/use_composer'
import type { CreatePollTarget, PeerPollTarget } from '../lib/place/composer'
import { DM_POLL_PRIVACY, PEER_POLL_PRIVACY } from '../lib/p2p/polls'
import { errorText } from '../lib/slices/ctx'
import { EmojiPicker } from './emoji_picker'
import { Button, IconButton } from './controls'
import { Row, Stack, Surface } from './layout'
import { SendLaterDialog } from './scheduled'
import { Chips, Dialog, FieldError, fieldCls, smallFieldCls } from './ui'
import { labelWith } from '../lib/names'

const KINDS: PollKind[] = ['single', 'multiple', 'ranked', 'rating', 'yes_no']
const SHOWS: ShowResults[] = ['always', 'after_vote', 'after_close']
const UNITS = [
  { label: 'minutes', mult: 60 },
  { label: 'hours', mult: 3600 },
  { label: 'days', mult: 86400 },
]

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <Stack gap="sm">
      <p className="text-xs font-medium tracking-wide text-on-surface-variant uppercase">{title}</p>
      {children}
    </Stack>
  )
}

function Toggle({
  label,
  hint,
  on,
  onChange,
  disabled = false,
}: {
  label: string
  hint: string
  on: boolean
  disabled?: boolean
  onChange: (on: boolean) => void
}) {
  return (
    <label className="flex cursor-pointer">
      <Surface as="span" pad="2xs" tone="plain" radius="none" place="flex-1">
        <Row as="span" gap="md" align="start">
          <input
            type="checkbox"
            disabled={disabled}
            aria-label={label}
            checked={on}
            onChange={e => onChange(e.target.checked)}
            className="size-4 shrink-0 accent-primary"
          />
          <span className="min-w-0">
            <span className="block text-sm text-on-surface">{label}</span>
            <span className="block text-xs text-on-surface-variant">{hint}</span>
          </span>
        </Row>
      </Surface>
    </label>
  )
}

export function CreatePollDialog({
  target,
  onClose,
}: {
  target: CreatePollTarget
  onClose: () => void
}) {
  return target.kind === 'peer' ? (
    <PeerCreate target={target} onClose={onClose} />
  ) : (
    <HostedCreate target={target} onClose={onClose} />
  )
}

function PeerCreate({ target, onClose }: { target: PeerPollTarget; onClose: () => void }) {
  const { place, key, list } = target
  const account = useAccount()
  const compose = composeAt(place, list)
  const here = useLive(compose.state).poll
  const available = (at: typeof here) =>
    place.app.isCurrent() &&
    account === place.account &&
    place.account.identities.viewed() === place.app &&
    at?.kind === 'peer' &&
    at.key === key
  const unavailable = 'You can no longer create a poll in this conversation.'
  const create = async (req: PollReq) => {
    if (!available(compose.state.get().poll)) return unavailable
    try {
      await place.app.p2pDm.createPoll(key, req)
      return null
    } catch (error) {
      return errorText(error)
    }
  }
  return (
    <PollForm
      onClose={onClose}
      create={create}
      stopped={available(here) ? null : unavailable}
      privacy={place.kind === 'p2pRoom' ? PEER_POLL_PRIVACY : DM_POLL_PRIVACY}
    />
  )
}

function HostedCreate({ target, onClose }: { target: PollTarget; onClose: () => void }) {
  const createPoll = useStore(s => s.createPoll)
  const schedulePoll = useStore(s => s.schedulePoll)
  const stopped = useStore(s => pollStop(pollTargetSwitches(s, target)))
  const canSchedule = useStore(
    s => pollTargetSwitches(s, target).part('scheduled_messages') !== null
  )
  const sealed = useStore(s => target.kind === 'dm' && dmPollSealed(s, target.id))
  return (
    <PollForm
      onClose={onClose}
      stopped={stopped}
      create={req => createPoll(target, req)}
      schedule={canSchedule && !sealed ? (req, at) => schedulePoll(target, req, at) : undefined}
      privacy={sealed ? SEALED_POLL_PRIVACY : undefined}
      fixedOptions={sealed}
    />
  )
}

function PollForm({
  onClose,
  stopped,
  create,
  schedule,
  privacy,
  fixedOptions = false,
}: {
  onClose: () => void
  stopped: string | null
  create: (req: PollReq) => Promise<string | null>
  schedule?: (req: PollReq, at: number) => Promise<string | null>
  privacy?: string
  // Only the author's options: nobody adds more.
  fixedOptions?: boolean
}) {
  const { inSession } = useAccount().lifetime
  const [later, setLater] = useState(false)
  const [d, setD] = useState<PollDraft>(emptyDraft)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [picker, setPicker] = useState<number | null>(null)
  const [custom, setCustom] = useState(false)
  const [amount, setAmount] = useState('2')
  const [mult, setMult] = useState(3600)
  const anchors = useRef<(HTMLButtonElement | null)[]>([])
  const patch = (p: Partial<PollDraft>) => {
    setD(cur => ({ ...cur, ...p }))
    setError(null)
  }
  const setOption = (i: number, p: Partial<PollDraft['options'][number]>) =>
    patch({ options: d.options.map((o, j) => (j === i ? { ...o, ...p } : o)) })
  const written = writtenKind(d.kind)
  const count = d.options.filter(o => o.text.trim()).length
  const duration = custom ? Math.round(Number(amount) * mult) : d.duration
  const draft = { ...d, duration }
  const problem = stopped ?? draftError(draft)
  const submit = async () => {
    if (problem) {
      setError(problem)
      return
    }
    setBusy(true)
    const close = inSession(onClose)
    const err = await create(draftRequest(draft))
    setBusy(false)
    if (err) setError(err)
    else close()
  }
  return (
    <Dialog title="Create poll" onClose={onClose} full>
      <Stack gap="lg">
        <Stack as="label" gap="xs">
          <span className="text-sm text-on-surface">Question</span>
          <input
            autoFocus
            value={d.question}
            maxLength={POLL_QUESTION_MAX}
            onChange={e => patch({ question: e.target.value })}
            placeholder="What do you want to ask?"
            className={fieldCls}
          />
        </Stack>
        <Section title="Kind">
          <Chips
            label="Kind"
            value={d.kind}
            options={KINDS.map(k => ({ value: k, label: KIND_LABELS[k] }))}
            onChange={kind => patch({ kind })}
          />
        </Section>
        {written && (
          <Section title="Options">
            <Stack as="ul" gap="xs">
              {d.options.map((o, i) => (
                <Row key={i} as="li" gap="xs">
                  <IconButton
                    ref={el => {
                      anchors.current[i] = el
                    }}
                    onClick={() => (o.emoji ? setOption(i, { emoji: null }) : setPicker(i))}
                    {...(o.emoji ? { glyph: o.emoji } : { icon: Smile })}
                    label={
                      o.emoji
                        ? labelWith`Remove emoji of option ${i + 1}`
                        : labelWith`Add an emoji to option ${i + 1}`
                    }
                    tooltip={o.emoji ? 'Remove emoji' : 'Add an emoji'}
                  />
                  <input
                    value={o.text}
                    maxLength={POLL_OPTION_MAX}
                    onChange={e => setOption(i, { text: e.target.value })}
                    onKeyDown={e => {
                      if (
                        e.key === 'Enter' &&
                        i === d.options.length - 1 &&
                        d.options.length < POLL_OPTIONS_MAX
                      ) {
                        e.preventDefault()
                        patch({ options: [...d.options, { text: '', emoji: null }] })
                      }
                    }}
                    placeholder={`Option ${i + 1}`}
                    aria-label={`Option ${i + 1}`}
                    className={fieldCls}
                  />
                  <IconButton
                    icon={Trash2}
                    label={labelWith`Remove option ${i + 1}`}
                    disabled={d.options.length <= 2}
                    onClick={() => patch({ options: d.options.filter((_, j) => j !== i) })}
                  />
                </Row>
              ))}
            </Stack>
            {d.options.length < POLL_OPTIONS_MAX && (
              <Button
                icon={Plus}
                onClick={() => patch({ options: [...d.options, { text: '', emoji: null }] })}
                place="self-start"
              >
                Add option
              </Button>
            )}
            {d.kind === 'multiple' && (
              <Row gap="sm" wrap>
                <span className="text-sm text-on-surface">Pick from</span>
                <input
                  type="number"
                  min={1}
                  max={Math.max(1, count)}
                  value={d.minChoices}
                  onChange={e => patch({ minChoices: Number(e.target.value) || 1 })}
                  aria-label="Fewest choices"
                  className={`${smallFieldCls} w-16 flex-none`}
                />
                <span className="text-sm text-on-surface">to</span>
                <input
                  type="number"
                  min={1}
                  max={Math.max(1, count)}
                  value={d.maxChoices ?? Math.max(count, 1)}
                  onChange={e => patch({ maxChoices: Number(e.target.value) || null })}
                  aria-label="Most choices"
                  className={`${smallFieldCls} w-16 flex-none`}
                />
                <span className="text-sm text-on-surface-variant">options</span>
              </Row>
            )}
            {d.kind === 'ranked' && (
              <p className="text-xs text-on-surface-variant">
                Voters rank some or all options. The winner is found by instant runoff.
              </p>
            )}
          </Section>
        )}
        {d.kind === 'rating' && (
          <Section title="Scale">
            <Chips
              label="Scale"
              value={d.scale}
              options={[
                { value: 5, label: '1 to 5' },
                { value: 10, label: '1 to 10' },
              ]}
              onChange={scale => patch({ scale })}
            />
          </Section>
        )}
        <Section title="Show results">
          <Chips
            label="Show results"
            value={d.showResults}
            options={SHOWS.map(v => ({ value: v, label: RESULTS_LABELS[v] }))}
            onChange={showResults => patch({ showResults })}
          />
          {privacy && d.showResults !== 'always' && (
            <p className="text-xs text-on-surface-variant">
              The app hides results until{' '}
              {d.showResults === 'after_vote' ? 'you vote or the poll closes' : 'the poll closes'}.
              Participants’ devices still receive the ballots.
            </p>
          )}
          {d.showResults === 'after_vote' && d.allowChange && (
            <p className="text-xs text-on-surface-variant">
              People can vote, see the results and then remove their vote.
            </p>
          )}
        </Section>
        <Section title="Deadline">
          <Chips
            label="Deadline"
            value={custom ? 'custom' : String(d.duration)}
            options={[
              ...DURATION_PRESETS.map(p => ({ value: String(p.seconds), label: p.label })),
              { value: 'custom', label: 'Custom' },
            ]}
            onChange={v => {
              if (v === 'custom') {
                setCustom(true)
                setError(null)
                return
              }
              setCustom(false)
              patch({ duration: v === 'null' ? null : Number(v) })
            }}
          />
          {custom && (
            <Row gap="sm">
              <input
                type="number"
                min={1}
                value={amount}
                onChange={e => {
                  setAmount(e.target.value)
                  setError(null)
                }}
                aria-label="Deadline amount"
                className={`${smallFieldCls} w-24 flex-none`}
              />
              <select
                value={mult}
                onChange={e => setMult(Number(e.target.value))}
                aria-label="Deadline unit"
                className={`${smallFieldCls} flex-none`}
              >
                {UNITS.map(u => (
                  <option key={u.mult} value={u.mult}>
                    {u.label}
                  </option>
                ))}
              </select>
              <span className="text-xs text-on-surface-variant">
                up to {POLL_DURATION_MAX / 86400} days
              </span>
            </Row>
          )}
        </Section>
        <Section title="Settings">
          <Toggle
            label="Anonymous"
            hint={privacy ?? 'Nobody can see who voted for what.'}
            disabled={!!privacy}
            on={d.anonymous}
            onChange={anonymous => patch({ anonymous })}
          />
          <Toggle
            label="Allow changing votes"
            hint="Voters can change or remove their vote while the poll is open."
            on={d.allowChange}
            onChange={allowChange => patch({ allowChange })}
          />
          {written && !fixedOptions && (
            <Toggle
              label="Let others add options"
              hint={`Anyone who can vote can add options, up to ${POLL_OPTIONS_MAX}.`}
              on={d.allowAdd}
              onChange={allowAdd => patch({ allowAdd })}
            />
          )}
        </Section>
        <FieldError message={stopped ?? error} />
        <Row gap="sm" justify="end">
          <Button size="md" onClick={onClose}>
            Cancel
          </Button>
          {schedule && (
            <Button
              size="md"
              data-poll-later
              disabled={busy || stopped !== null}
              onClick={() => (problem ? setError(problem) : setLater(true))}
            >
              Send later
            </Button>
          )}
          <Button
            variant="filled"
            size="md"
            data-poll-create
            disabled={busy || stopped !== null}
            onClick={() => void submit()}
          >
            Post poll
          </Button>
        </Row>
      </Stack>
      {later && schedule && (
        <SendLaterDialog
          side="hosted"
          onClose={() => setLater(false)}
          onPick={async at => {
            const close = inSession(onClose)
            const e = await schedule(draftRequest(draft), at)
            if (!e) close()
            return e
          }}
        />
      )}
      {picker !== null && (
        <EmojiPicker
          anchor={anchors.current[picker] ?? null}
          onPick={emoji => {
            setOption(picker, { emoji })
            setPicker(null)
          }}
          onClose={() => setPicker(null)}
        />
      )}
    </Dialog>
  )
}

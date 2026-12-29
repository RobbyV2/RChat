'use client'

import { useEffect, useId, useState } from 'react'
import { ChartNoAxesColumn, Check, Plus, Trash2 } from 'lucide-react'
import type { ShowResults } from '../../../lib/api/gen'
import { plural } from '../../../lib/bytes'
import { useAccount, useStore } from '../../../lib/client/react'
import { labelWith } from '../../../lib/label'
import { DURATION_PRESETS, POLL_OPTIONS_MAX, RESULTS_LABELS } from '../../../lib/polls'
import type { Post, PostSource } from '../../../lib/profile_posts/model'
import {
  pollView,
  updatePoll,
  validBallot,
  type ProfilePoll,
  type ProfilePollInput,
} from '../../../lib/profile_posts/polls'
import { useSocialAccess } from '../../../lib/profile_posts/social_access'
import { Button, CheckRow, IconButton, RadioRow, Select, TextField } from '../../controls'
import { Covered } from '../../covered'
import { Grid, Row, Stack } from '../../layout'
import { useAction } from '../../loaded'
import { FieldError, Masked } from '../../ui'

const durations = [
  { label: '5 minutes', seconds: 300 },
  { label: '30 minutes', seconds: 1800 },
  ...DURATION_PRESETS.filter(d => d.seconds !== null),
  { label: '30 days', seconds: 30 * 86400 },
]
const policies: ShowResults[] = ['after_vote', 'after_close', 'always']

export function PollEditor({
  value,
  onChange,
  disabled,
}: {
  value?: ProfilePollInput
  onChange: (value: ProfilePollInput | undefined) => void
  disabled?: boolean
}) {
  const enabled = useStore(
    s =>
      s.settings.polls !== false &&
      s.settings.post_polls !== false &&
      s.settings.profile_posts !== false
  )
  if (!value)
    return enabled ? (
      <Button
        icon={ChartNoAxesColumn}
        place="max-w-full"
        disabled={disabled}
        onClick={() =>
          onChange({ options: ['', ''], multiple: false, expires_in: 86400, results: 'after_vote' })
        }
      >
        Add poll
      </Button>
    ) : null
  const options = value.options
  const patch = (change: Partial<ProfilePollInput>) => onChange({ ...value, ...change })
  return (
    <Stack as="fieldset" gap="sm" place="min-w-0">
      <Row as="legend" gap="xs" wrap>
        <ChartNoAxesColumn size={16} aria-hidden />
        Poll
      </Row>
      <p className="text-xs text-on-surface-variant">
        Use the post text for your question. Readers can change their vote until the poll closes.
      </p>
      {options.map((text, i) => (
        <Row key={i} gap="xs">
          <TextField
            label={labelWith`Poll option ${i + 1}`}
            labelShown={false}
            placeholder={`Option ${i + 1}`}
            value={text}
            required
            disabled={disabled || !enabled}
            onChange={event =>
              patch({
                options: options.map((option, j) => (i === j ? event.target.value : option)),
              })
            }
          />
          {options.length > 2 && (
            <IconButton
              icon={Trash2}
              label={labelWith`Remove option ${i + 1}`}
              disabled={disabled || !enabled}
              onClick={() => patch({ options: options.filter((_, j) => j !== i) })}
            />
          )}
        </Row>
      ))}
      {options.length < POLL_OPTIONS_MAX && (
        <Button
          icon={Plus}
          place="self-start"
          disabled={disabled || !enabled}
          onClick={() => patch({ options: [...options, ''] })}
        >
          Add option
        </Button>
      )}
      <CheckRow
        label="Allow multiple choices"
        checked={!!value.multiple}
        disabled={disabled || !enabled}
        onChange={multiple => patch({ multiple })}
      />
      <Grid cols="phrase" gap="sm" align="end">
        <Select
          label="Close after"
          fill
          value={value.expires_in}
          disabled={disabled || !enabled}
          onChange={e => patch({ expires_in: Number(e.target.value) })}
        >
          {durations.map(d => (
            <option key={d.seconds} value={d.seconds ?? undefined}>
              {d.label}
            </option>
          ))}
        </Select>
        <Select
          label="Show results"
          fill
          value={value.results ?? 'after_vote'}
          disabled={disabled || !enabled}
          onChange={e => {
            const results = policies.find(value => value === e.target.value)
            if (results) patch({ results })
          }}
        >
          {policies.map(policy => (
            <option key={policy} value={policy}>
              {RESULTS_LABELS[policy]}
            </option>
          ))}
        </Select>
      </Grid>
      {!enabled && <p role="status">Polls are off. Remove the poll before publishing.</p>}
      <Button
        variant="danger"
        place="self-start"
        disabled={disabled}
        onClick={() => onChange(undefined)}
      >
        Remove poll
      </Button>
    </Stack>
  )
}

type Props = { post: Post; source: PostSource; changed?: () => void }

export function PostPoll(props: Props) {
  const { post, source } = props
  if (source.kind !== 'hosted' || !post.poll) return null
  return (
    <Ballot
      {...props}
      key={JSON.stringify([source.viewer, post.author, post.id, post.poll.choices])}
      initial={post.poll}
    />
  )
}

function Ballot({ post, source, changed, initial }: Props & { initial: ProfilePoll }) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const access = useSocialAccess()
  const enabled = useStore(s => s.settings.polls !== false)
  const signedIn = useStore(
    s =>
      !!source.viewer &&
      !!s.token &&
      !s.guest &&
      !s.signedOut &&
      !s.authExpired &&
      s.me?.username === source.viewer
  )
  const blocked = useStore(
    s =>
      s.blocked[post.author] ||
      s.streamer ||
      s.settings.profile_posts === false ||
      s.settings.post_polls === false ||
      (!source.viewer && (s.settings.guest_posts === false || s.settings.guests_enabled === false))
  )
  const [saved, setSaved] = useState<{ from: ProfilePoll; poll: ProfilePoll }>()
  const [draft, setDraft] = useState<number[]>()
  const [confirm, setConfirm] = useState(false)
  const [wake, tick] = useState(0)
  const action = useAction()
  const group = useId()
  const poll = saved?.from === initial ? saved.poll : initial
  const { choices, totals, closed } = pollView(poll, signedIn, account.time.now())
  const mine = signedIn && source.viewer === post.author
  const canVote = signedIn && enabled && access?.profile_posts && access.post_polls && !closed
  const selection = draft ?? choices
  const same = choices.length === selection.length && choices.every(i => selection.includes(i))
  useEffect(() => {
    if (closed) return
    // A thirty-day poll can outlive a single browser timeout.
    const remaining = poll.expires_at * 1000 - account.time.now()
    return account.time.after(Math.min(2_000_000_000, Math.max(0, remaining)), () => {
      tick(n => n + 1)
      if (account.time.now() >= poll.expires_at * 1000 && !session.aborted) changed?.()
    })
  }, [account, changed, closed, poll.expires_at, session, wake])
  if (
    blocked ||
    session.aborted ||
    post.user?.username !== post.author ||
    (source.viewer && (!signedIn || !access)) ||
    (!signedIn && post.audience !== 'public') ||
    (post.audience === 'private' && !mine) ||
    (access && (!access.profile_posts || !access.post_polls))
  )
    return null

  const submit = (ballot?: number[]) => {
    void action.run(async () => {
      const next = await updatePoll(account, source, post, session, ballot)
      setSaved({ from: initial, poll: next })
      setDraft(undefined)
      setConfirm(false)
      changed?.()
    })
  }
  return (
    <Stack as="fieldset" gap="sm" place="min-w-0" text="sm">
      <Row as="legend" gap="xs" wrap>
        <ChartNoAxesColumn size={16} aria-hidden />
        {poll.multiple ? 'Multiple choice' : 'Single choice'}
      </Row>
      {poll.options.map((text, index) => {
        const voted = choices.includes(index)
        const checked = selection.includes(index)
        const count = totals?.counts[index] ?? 0
        const share = totals?.voters ? Math.round((100 * count) / totals.voters) : 0
        const label = (
          <Covered what="status" dir="auto" look="wrap-anywhere">
            <Masked text={text} own={mine} />
          </Covered>
        )
        const input = { checked, label, disabled: action.busy || confirm, name: group }
        return (
          <Stack gap="3xs" key={index}>
            <Row gap="xs" justify="between" wrap>
              <Stack gap="none" place="grow basis-40 max-w-full">
                {canVote ? (
                  poll.multiple ? (
                    <CheckRow
                      {...input}
                      onChange={on =>
                        setDraft(on ? [...selection, index] : selection.filter(i => i !== index))
                      }
                    />
                  ) : (
                    <RadioRow {...input} onChange={() => setDraft([index])} />
                  )
                ) : (
                  label
                )}
              </Stack>
              {(voted || totals) && (
                <Row
                  as="span"
                  gap="xs"
                  text="xs"
                  ink="muted"
                  place="ml-auto"
                  look="tabular-nums wrap-anywhere"
                  wrap
                >
                  {voted && <Check size={16} className="text-primary" aria-label="Your vote" />}
                  {totals && (
                    <span>
                      {share}% · {plural(count, 'vote')}
                    </span>
                  )}
                </Row>
              )}
            </Row>
            {totals && (
              <span className="h-1 rounded-full bg-surface-container-highest" aria-hidden>
                <span
                  className="block h-full rounded-full bg-primary"
                  style={{ width: share + '%' }}
                />
              </span>
            )}
          </Stack>
        )
      })}
      <Row gap="xs" text="xs" ink="muted" wrap role="status">
        {totals && <span>{plural(totals.voters, 'voter')} ·</span>}
        {closed ? 'Poll closed' : 'Closes ' + new Date(poll.expires_at * 1000).toLocaleString()}
        {!totals && !closed && (
          <span>
            {poll.results === 'after_vote' && signedIn
              ? 'Results appear after you vote or the poll closes.'
              : 'Results appear when the poll closes.'}
          </span>
        )}
      </Row>
      {!closed && (
        <Row gap="xs" wrap>
          {confirm && mine ? (
            <>
              <span>Close now and show the final results?</span>
              <Button disabled={action.busy} onClick={() => setConfirm(false)}>
                Cancel
              </Button>
              <Button variant="filled" busy={action.busy} onClick={() => submit()}>
                Close now
              </Button>
            </>
          ) : (
            <>
              {canVote && (
                <Button
                  variant="filled"
                  busy={action.busy}
                  disabled={same || !validBallot(poll, selection)}
                  onClick={() => submit(selection)}
                >
                  {choices.length ? 'Change vote' : 'Vote'}
                </Button>
              )}
              {mine && (
                <Button disabled={action.busy} onClick={() => setConfirm(true)}>
                  Close poll
                </Button>
              )}
              {!signedIn && enabled && <span className="text-xs">Sign in to vote.</span>}
            </>
          )}
        </Row>
      )}
      <FieldError message={action.error} />
    </Stack>
  )
}

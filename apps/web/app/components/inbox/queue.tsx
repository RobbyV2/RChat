'use client'

import { useRef, useState } from 'react'
import { Check, ExternalLink, ListChecks, Plug, Send, Webhook, X } from 'lucide-react'
import { inboxHookBody } from '../../lib/inbox/hook'
import { useAccount } from '../../lib/client/react'
import { isPeer } from '../../lib/inbox/mailbox'
import { ACTIONS, LIMITS } from '../../lib/inbox/program'
import { repeatable, sameScope, type Job, type Result } from '../../lib/inbox/queue'
import { instanceAddress } from '../../lib/names'
import { useLive } from '../../lib/place/react'
import { Secret } from '../../lib/secret'
import { Badge, Button, CheckRow, IconButton } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { EmptyState } from '../layout/panel_list'
import { Name, NameInput } from '../name'
import { useElapsed } from '../notices'
import { fieldCls } from '../ui'
import { Hint, Identity, InboxDialog, LocalText, PeerMark, Place, Sender } from './shared'

export function QueueButton({ open }: { open(): void }) {
  const { pending, grants, missed } = useLive(useAccount().mailbox.queue)
  const n = pending.length
  return (
    <IconButton
      label="Action queue"
      icon={ListChecks}
      tone={n || grants.length ? 'primary' : 'plain'}
      onClick={open}
      aria-haspopup="dialog"
    >
      {(n > 0 || missed > 0) && (
        <Badge tone={n ? 'primary' : 'neutral'} place="absolute top-0 right-0">
          {n || '!'}
        </Badge>
      )}
    </IconButton>
  )
}

function Remaining({ item }: { item: Pick<Job, 'expires' | 'wallExpiry'> }) {
  useElapsed(item.expires, true)
  const minutes = Math.ceil(useAccount().mailbox.queue.remaining(item) / 60_000)
  return <span>{minutes > 0 ? minutes + ' min left' : 'Expired'}</span>
}

function Scope({ job }: { job: Job }) {
  const { conn } = useAccount()
  const peer = isPeer(job)
  return (
    <Stack gap="xs">
      <Row gap="xs" wrap look="text-sm">
        <span className="text-on-surface-variant">From</span>
        <Sender entry={job} />
        <span className="text-on-surface-variant">· {job.kind.replaceAll('_', ' ')}</span>
      </Row>
      <Row gap="xs" wrap look="text-sm">
        <span className="text-on-surface-variant">In</span>
        <Place entry={job} />
      </Row>
      <Row gap="xs" wrap look="text-sm">
        <span className="text-on-surface-variant">{peer ? 'P2P identity' : 'Account'}</span>
        {peer && (
          <PeerMark actor={{ ...job.actor, username: job.identity, display_name: job.label }} />
        )}
        <Identity peer={peer} label={job.label} />
        {!peer && (
          <>
            {job.identity !== job.label && <LocalText>@{job.identity}</LocalText>}
            <Name of={instanceAddress(conn.origin)} fit="line" look="truncate" />
          </>
        )}
      </Row>
      {job.protection && <Hint>{job.protection}</Hint>}
    </Stack>
  )
}

const button = {
  send: 'Send message',
  webhook: 'Call webhook',
  plugin: 'Run plugin action',
  queue: 'Done',
} as const
const icons = { send: Send, webhook: Webhook, plugin: Plug, queue: Check }

function ActionReview({ job, jump }: { job: Job; jump(): void }) {
  const { queue } = useAccount().mailbox
  const { running, grants } = useLive(queue)
  const replaces = grants.some(g => sameScope(g.job, job))
  const [repeat, setRepeat] = useState(false)
  const [opening, setOpening] = useState(false)
  const [gone, setGone] = useState(false)
  const [origin, setOrigin] = useState<string | null>(null)
  const [entered, setEntered] = useState(false)
  const hook = useRef<HTMLInputElement>(null)
  const kind = job.action.kind
  const active = running === job.id
  const canRepeat = queue.canGrant(job)
  const retryAt = queue.retryAt(job)
  const now = useElapsed(retryAt, true)
  const seconds = retryAt === null ? 0 : Math.max(1, Math.ceil((retryAt - now) / 1000))
  const approve = () => {
    if (queue.retryAt(job) !== null) return
    const url = kind === 'webhook' ? Secret.from(hook.current?.value) : null
    if (kind === 'webhook' && (!url || !origin || queue.hookOrigin(url) !== origin)) return
    if (hook.current) hook.current.value = ''
    void queue.approve(job.id, { repeat: canRepeat && repeat, ...(url ? { url } : {}) })
  }
  return (
    <Surface pad="md" gap="md" tone="base" radius="lg">
      <Row gap="sm" justify="between" wrap>
        <h3 className="text-sm font-medium">
          <LocalText>{job.name}</LocalText>
        </h3>
        <span className="text-xs text-on-surface-variant">
          <Remaining item={job} />
        </span>
      </Row>
      <Scope job={job} />
      <Stack gap="xs">
        <span className="text-sm font-medium">{kind === 'queue' ? 'Task' : ACTIONS[kind]}</span>
        <LocalText>{job.action.value}</LocalText>
      </Stack>
      {kind === 'webhook' && (
        <Stack gap="sm">
          <Stack as="label" gap="xs">
            <span className="text-sm font-medium">Webhook URL</span>
            <NameInput
              className={fieldCls}
              ref={hook}
              type="password"
              autoComplete="off"
              autoCapitalize="off"
              maxLength={2048}
              spellCheck={false}
              placeholder="https://…"
              disabled={active}
              onChange={e => {
                const url = Secret.from(e.target.value)
                setEntered(!!url)
                setOrigin(url ? queue.hookOrigin(url) : null)
                setRepeat(false)
              }}
            />
          </Stack>
          {origin ? (
            <Hint>
              Send to <Name of={instanceAddress(origin)} />. The address stays in memory only.
            </Hint>
          ) : (
            entered && (
              <p role="alert" className="text-sm text-error">
                Use a public HTTPS site with a path. Remove ports, login details, query strings and
                fragments.
              </p>
            )
          )}
          <Hint>
            The site sees your IP address, browser origin and when a rule matched. It must allow
            cross-origin requests. The only data sent is <code>{inboxHookBody}</code>.
          </Hint>
        </Stack>
      )}
      {kind === 'plugin' && job.plugin && (
        <Hint>
          <LocalText>{job.plugin.label}</LocalText> receives a match signal. Its existing
          permissions still apply.
        </Hint>
      )}
      {!active && replaces && (
        <Hint>
          Approving this match revokes the previous permission for this action. Select repeat to
          replace it.
        </Hint>
      )}
      {repeatable(job) && !canRepeat && (
        <Hint>Revoke a temporary permission to allow more repeats.</Hint>
      )}
      {canRepeat && (
        <CheckRow
          checked={repeat}
          onChange={setRepeat}
          disabled={active}
          label="Allow the next five matches for 30 minutes"
          line="Only this action, rule, sender, conversation and notification type on this device. At most once per minute. You can revoke permission here."
        />
      )}
      {gone && (
        <p role="alert" className="text-sm text-error">
          This notification is no longer available for review.
        </p>
      )}
      <Row gap="xs" wrap>
        <Button
          icon={ExternalLink}
          busy={opening}
          disabled={active}
          onClick={async () => {
            setOpening(true)
            if (await queue.open(job.id)) jump()
            else setGone(true)
            setOpening(false)
          }}
        >
          Open
        </Button>
        <Button icon={X} place="ml-auto" onClick={() => queue.dismiss(job.id)}>
          {active ? 'Stop' : 'Dismiss'}
        </Button>
        <Button
          variant="filled"
          busy={active}
          icon={icons[kind]}
          onClick={approve}
          disabled={running !== null || seconds > 0 || opening || (kind === 'webhook' && !origin)}
        >
          {button[kind]}
          {!active && seconds > 0 && ' (' + seconds + 's)'}
        </Button>
      </Row>
    </Surface>
  )
}

const results: Record<Result, string> = {
  sent: 'Sent',
  done: 'Done',
  skipped: 'Skipped',
  expired: 'Expired',
  failed: 'Couldn’t confirm delivery',
  limited: 'Rate limited',
  cancelled: 'Stopped before confirmation',
}

export function ReviewQueue({ close, jump }: { close(): void; jump(): void }) {
  const { queue } = useAccount().mailbox
  const { grants, pending, recent, missed } = useLive(queue)
  const [clear, setClear] = useState(false)
  return (
    <InboxDialog title="Action queue" close={close} wide>
      <Hint>
        Only new unread notifications can add actions. Reviews expire in 15 minutes. Delivery skips
        a match if it’s read or leaves the newest unread page. Stopping can’t recall a sent message.
      </Hint>
      {missed > 0 && (
        <p role="status" className="text-sm text-error">
          Some arrivals couldn’t be queued. This tab holds {LIMITS.pending} reviews and allows{' '}
          {LIMITS.minute} attempts a minute.
        </p>
      )}
      {grants.length > 0 && (
        <Stack gap="sm">
          <h3 className="font-medium">Temporary permissions</h3>
          {grants.map(g => (
            <Surface key={g.job.id} tone="base" pad="md" gap="sm" radius="lg">
              <LocalText>
                {g.job.name} · {g.job.action.value}
              </LocalText>
              <Scope job={g.job} />
              {g.origin && <Name of={instanceAddress(g.origin)} />}
              <Row gap="sm" justify="between" wrap>
                <span className="text-sm">
                  {g.remaining} uses left · <Remaining item={g} />
                </span>
                <Button onClick={() => queue.revoke(g.job.id)}>Revoke</Button>
              </Row>
            </Surface>
          ))}
        </Stack>
      )}
      {!pending.length && <EmptyState contained>Nothing waiting for review.</EmptyState>}
      {pending.map(job => (
        <ActionReview key={job.id} job={job} jump={jump} />
      ))}
      {(pending.length > 0 || grants.length > 0) && (
        <Row gap="sm" justify="end" wrap>
          {clear && <Button onClick={() => setClear(false)}>Cancel</Button>}
          <Button
            variant="danger"
            onClick={() => {
              if (clear) queue.clear()
              setClear(!clear)
            }}
          >
            {clear ? 'Dismiss all and revoke permissions' : 'Clear queue'}
          </Button>
        </Row>
      )}
      {(recent.length > 0 || missed > 0) && (
        <Stack gap="xs">
          <Row gap="sm" justify="between">
            <h3 className="text-sm font-medium">This session</h3>
            <Button onClick={queue.clearActivity}>Clear history</Button>
          </Row>
          {recent.map(activity => (
            <Row key={activity.id} justify="between" align="baseline" gap="xs" wrap look="text-sm">
              <LocalText>
                {activity.name} · {ACTIONS[activity.kind]}
              </LocalText>
              <span className="text-on-surface-variant">{results[activity.result]}</span>
            </Row>
          ))}
        </Stack>
      )}
    </InboxDialog>
  )
}

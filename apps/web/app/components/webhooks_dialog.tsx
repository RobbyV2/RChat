'use client'
import { tooltipText } from '../lib/controls'

import { Covered } from './covered'
import { ask, sendTo } from '../lib/asks'
import { asAccount, pictured } from '../lib/people'
import { instanceName, personCalled, personName, labelWith } from '../lib/names'
import { Name, useNameLabels } from './name'
import { useAccount } from '../lib/client/react'

import { useCallback, useEffect, useState, type ReactNode } from 'react'
import {
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  KeyRound,
  Pencil,
  Plus,
  Power,
  Send,
  Trash2,
  UserCheck,
} from 'lucide-react'
import { errorText, useStore } from '../lib/store'
import { copyText } from '../lib/clipboard'
import { fullTimeOf, relativeTime } from '../lib/timestamps'
import type { UserRef } from '../lib/types'
import {
  OUTGOING_EVENTS,
  OUTGOING_MAX,
  OWNER_NOTE,
  deliveryText,
  eventLabel,
  nameProblem,
  outgoingReach,
  outgoingUrl,
  TAKEOVER_URL,
  takeoverUrlProblem,
  takesOver,
  urlProblem,
  type Delivery,
  type OutgoingList,
  type OutgoingWebhook,
} from '../lib/webhooks'
import { AvatarPicker } from './avatar_picker'
import { UserAvatar } from './user_avatar'
import { Button, IconButton, Tab } from './controls'
import { Grid, Row, Stack, Surface } from './layout'
import { Dialog, FieldError, fieldCls, Masked, sectionCls } from './ui'
import { useCopied } from '../lib/use_copied'
import { useInstanceLabel } from './instance_badge'
import { time } from '../lib/platform/time'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { HostedServer, type P2pRoom } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import {
  webhooks,
  type HookChannel,
  type HookForm,
  type HookRow,
  type PlaceWebhooks,
} from '../lib/place/webhooks'
import { longPress } from './context_menu'

// Who made a webhook, on its own line under its details.
export function CreatorNote({ creator }: { creator: UserRef }) {
  return (
    <Row as="p" gap="2xs">
      <span className="shrink-0 text-xs text-on-surface-variant">by</span>
      <Name
        of={personName(asAccount(creator, 'webhook'))}
        withUsername
        look="flex min-w-0 text-xs text-on-surface-variant"
      />
    </Row>
  )
}

const DEFAULT_COLOR = '#5c6bc0'

const ago = (seconds: number) => relativeTime(seconds * 1000, time().now())

export default function WebhooksDialog() {
  const dialog = useStore(s => s.activeDialog)
  return dialog?.kind === 'webhooks' ? <Webhooks server={dialog.server} /> : null
}

type Tab = 'incoming' | 'outgoing'

function Webhooks({ server }: { server: string }) {
  const openDialog = useStore(s => s.openDialog)
  const [tab, setTab] = useState<Tab>('incoming')
  const back = () => openDialog({ kind: 'server_settings', server, section: 'integrations' })
  return (
    <Dialog full title="Webhooks" onClose={back}>
      <Stack gap="lg">
        <div className="rounded-full bg-surface-container">
          <Surface pad="2xs" tone="plain">
            <Row role="tablist" gap="2xs">
              <Tab selected={tab === 'incoming'} onClick={() => setTab('incoming')} place="flex-1">
                Incoming
              </Tab>
              <Tab selected={tab === 'outgoing'} onClick={() => setTab('outgoing')} place="flex-1">
                Outgoing
              </Tab>
            </Row>
          </Surface>
        </div>
        {tab === 'incoming' ? <Incoming server={server} /> : <Outgoing server={server} />}
      </Stack>
    </Dialog>
  )
}

function SecretBox({
  label,
  value,
  note,
  onDone,
}: {
  label: string
  value: string
  note: string
  onDone: () => void
}) {
  const [copied, flash] = useCopied()
  return (
    <div className="rounded-2xl border border-primary bg-primary-container/30">
      <Surface pad="md" gap="sm" tone="plain">
        <p className="text-sm font-medium text-on-surface">{label}</p>
        <Row gap="sm">
          <Surface pad="sm" tone="highest" radius="md" place="min-w-0 flex-1">
            <Covered
              what="secret"
              as="code"
              look="font-mono text-xs break-all text-on-surface select-all"
            >
              {value}
            </Covered>
          </Surface>
          <IconButton
            icon={copied ? Check : Copy}
            label={copied ? 'Copied' : 'Copy'}
            onClick={() => void copyText(value).then(flash)}
          />
        </Row>
        <p className="text-xs text-on-surface-variant">{note}</p>
        <Button onClick={onDone} place="self-end">
          Done
        </Button>
      </Surface>
    </div>
  )
}

function ChannelSelect({
  channels,
  value,
  onChange,
}: {
  channels: HookChannel[]
  value: string | null
  onChange: (key: string) => void
}) {
  return (
    <Stack as="label" gap="2xs">
      <span className="text-sm text-on-surface-variant">Channel</span>
      <select
        value={value ?? ''}
        onChange={e => onChange(e.target.value)}
        className={`${fieldCls} bg-surface-container-high text-on-surface`}
      >
        {channels.map(c => (
          <option key={c.key} value={c.key}>
            #{c.name}
          </option>
        ))}
      </select>
    </Stack>
  )
}

function HookEditor({
  initial,
  channels,
  busy,
  submit,
  submitLabel,
  onCancel,
}: {
  initial: HookForm
  channels: HookChannel[]
  busy: boolean
  submit: (f: HookForm) => Promise<string | null>
  submitLabel: string
  onCancel?: () => void
}) {
  const [form, setForm] = useState(initial)
  const [error, setError] = useState<string | null>(null)
  const save = async () => {
    const problem = nameProblem(form.name)
    if (problem) {
      setError(problem)
      return
    }
    setError(await submit(form))
  }
  return (
    <Surface pad="md" gap="md" tone="base">
      <Stack as="label" gap="2xs">
        <span className="text-sm text-on-surface-variant">Name</span>
        <input
          value={form.name}
          maxLength={80}
          onChange={e => setForm({ ...form, name: e.target.value })}
          placeholder="Deploy bot"
          className={`${fieldCls} text-on-surface`}
        />
      </Stack>
      <ChannelSelect
        channels={channels}
        value={form.channel}
        onChange={channel => setForm({ ...form, channel })}
      />
      <AvatarPicker
        username={`@webhook:${form.name}`}
        kind={form.kind}
        color={form.color}
        onKind={kind => setForm({ ...form, kind })}
        onColor={color => setForm({ ...form, color })}
      />
      <FieldError message={error} />
      <Row gap="sm" justify="end">
        {onCancel && (
          <Button size="md" onClick={onCancel}>
            Cancel
          </Button>
        )}
        <Button
          variant="filled"
          size="md"
          disabled={busy || form.channel === null}
          onClick={() => void save()}
        >
          {submitLabel}
        </Button>
      </Row>
    </Surface>
  )
}

function Incoming({ server }: { server: string }) {
  return <WebhooksSection place={HostedServer.open(useAccount(), server)} />
}

// The incoming webhooks of a server or a room.
export function WebhooksSection({ place }: { place: HostedServer | P2pRoom }) {
  const hooks = featureAt(webhooks, place)
  if (isUnsupported(hooks)) return null
  return <IncomingList hooks={hooks} />
}

function IncomingList({ hooks }: { hooks: PlaceWebhooks }) {
  const say = useNameLabels()
  const facts = useLive(hooks.facts)
  const secret = useLive(hooks.url)
  const { channels, editable } = facts
  const askConfirm = useStore(s => s.askConfirm)
  const [list, setList] = useState<HookRow[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [creating, setCreating] = useState(false)
  const [editing, setEditing] = useState<string | null>(null)

  const load = useCallback(() => {
    hooks
      .list()
      .then(setList)
      .catch((e: unknown) => setError(errorText(e)))
  }, [hooks])
  useEffect(load, [load, facts.rev])

  const channelName = (key: string) => channels.find(c => c.key === key)?.name ?? 'unknown'
  const failed = (e: unknown) => setError(errorText(e))

  const working = async (work: () => Promise<void>): Promise<string | null> => {
    setBusy(true)
    try {
      await work()
      return null
    } catch (e) {
      return errorText(e)
    } finally {
      setBusy(false)
    }
  }

  const create = (f: HookForm) =>
    working(async () => {
      await hooks.create(f)
      setCreating(false)
    })

  const save = (hook: HookRow, f: HookForm) =>
    working(async () => {
      await hooks.update(hook, f)
      setEditing(null)
    })

  const update = (hook: HookRow) => (f: HookForm) => {
    const moving = f.channel !== null && f.channel !== hook.channel
    const note = moving ? hooks.ownerNote(hook) : null
    if (note === null) return save(hook, f)
    return new Promise<string | null>(resolve =>
      askConfirm({
        title: 'Move webhook',
        body: `Move ${hook.name} to #${channelName(f.channel ?? hook.channel)}? ${note}`,
        confirm: 'Move',
        action: () => void save(hook, f).then(resolve),
      })
    )
  }

  const resetUrl = (hook: HookRow) => {
    const note = hooks.ownerNote(hook)
    askConfirm({
      title: 'New webhook URL',
      body: `Make a new URL for ${hook.name}? The current URL stops working right away.${note ? ` ${note}` : ''}`,
      confirm: 'Make new URL',
      action: () => void hooks.newUrl(hook).catch(failed),
    })
  }

  const takeOver = (hook: HookRow) =>
    askConfirm({
      title: 'Take over webhook',
      body: `Take over ${hook.name}? Your devices sign its posts from now on. It gets a new URL on your instance, and its current URL stops working.`,
      confirm: 'Take over',
      action: () => void hooks.takeOver?.(hook).catch(failed),
    })

  const remove = (hook: HookRow) =>
    askConfirm({
      title: hook.follow !== null ? 'Remove follow' : 'Delete webhook',
      body:
        hook.follow !== null
          ? 'Copies already here stay. New posts stop arriving.'
          : `Delete ${hook.name}? Its URL stops working. Messages it posted stay.`,
      confirm: hook.follow !== null ? 'Remove' : 'Delete',
      action: () => void hooks.remove(hook).catch(failed),
    })

  const first = channels[0]?.key ?? null
  return (
    <Stack gap="2xl" data-webhooks>
      <Stack gap="md">
        <p className="text-sm text-on-surface-variant">{facts.lead}</p>
        {facts.notes.length > 0 && (
          <Stack as="ul" gap="3xs">
            {facts.notes.map(note => (
              <li key={note} className="text-xs text-on-surface-variant">
                {note}
              </li>
            ))}
          </Stack>
        )}
        {secret && (
          <SecretBox
            label={`URL of ${secret.name}`}
            value={secret.url}
            note={
              'Copy it now: it is shown only once. Anyone with this URL can post as the webhook. POST JSON like {"content": "Hello"}.'
            }
            onDone={hooks.dismissUrl}
          />
        )}
        <FieldError message={error} />
        {!editable ? (
          <p className="text-xs text-on-surface-variant">
            Only members who manage webhooks can change these.
          </p>
        ) : creating ? (
          <HookEditor
            initial={{ name: '', channel: first, kind: 'identicon', color: DEFAULT_COLOR }}
            channels={channels}
            busy={busy}
            submit={create}
            submitLabel="Create webhook"
            onCancel={() => setCreating(false)}
          />
        ) : (
          <Button
            variant="filled"
            size="md"
            icon={Plus}
            onClick={() => setCreating(true)}
            disabled={channels.length === 0}
            place="self-start"
          >
            New webhook
          </Button>
        )}
      </Stack>
      <section>
        <p className={sectionCls}>Webhooks</p>
        {list === null ? (
          <Surface pad="sm" inset="bar" tone="plain">
            <p className="text-sm text-on-surface-variant">Loading…</p>
          </Surface>
        ) : list.length === 0 ? (
          <Surface pad="sm" inset="bar" tone="plain">
            <p className="text-sm text-on-surface-variant">No webhooks yet.</p>
          </Surface>
        ) : (
          <Stack as="ul" gap="2xs">
            {list.map(h =>
              h.follow !== null ? (
                <Surface as="li" key={h.key} radius="lg" tone="high" pad="md">
                  <Row gap="sm" align="center">
                    <span className="min-w-0 flex-1 truncate">{h.follow}</span>
                    <span className="text-xs text-on-surface-variant">Followed channel</span>
                    <IconButton icon={Trash2} label="Remove follow" onClick={() => remove(h)} />
                  </Row>
                </Surface>
              ) : (
                <li
                  key={h.key}
                  data-webhook={h.name}
                  className="rounded-xl hover:bg-surface-container"
                  {...(editable && hooks.menu ? longPress((x, y) => hooks.menu?.(h, x, y)) : {})}
                >
                  <Surface pad="sm" gap="sm" tone="plain">
                    <Row gap="md">
                      <UserAvatar person={pictured(h.seed, h.avatar, 'webhook')} size={32} />
                      <div className="min-w-0 flex-1">
                        <Name
                          as="p"
                          of={personCalled(h.name, h.owner)}
                          look="truncate text-sm font-medium text-on-surface"
                        />
                        <p className="truncate text-xs text-on-surface-variant">
                          #{channelName(h.channel)}
                          {h.lastUsed !== undefined && (
                            <>
                              {' · '}
                              <span
                                {...tooltipText(h.lastUsed ? fullTimeOf(h.lastUsed) : undefined)}
                              >
                                {h.lastUsed ? `used ${ago(h.lastUsed)}` : 'never used'}
                              </span>
                            </>
                          )}
                          {h.pending > 0 && ` · ${h.pending} waiting`}
                        </p>
                        {h.by && (
                          <Row as="p" gap="2xs">
                            <span className="shrink-0 text-xs text-on-surface-variant">by</span>
                            <Name
                              of={h.by}
                              withUsername
                              look="flex min-w-0 text-xs text-on-surface-variant"
                            />
                          </Row>
                        )}
                      </div>
                      {editable && (
                        <>
                          <IconButton
                            icon={Pencil}
                            label={labelWith`Edit ${say(personCalled(h.name, h.owner))}`}
                            tooltip="Edit"
                            onClick={() => setEditing(editing === h.key ? null : h.key)}
                          />
                          {h.mine ? (
                            <IconButton
                              icon={KeyRound}
                              label={labelWith`New URL for ${say(personCalled(h.name, h.owner))}`}
                              tooltip="New URL"
                              onClick={() => resetUrl(h)}
                            />
                          ) : (
                            hooks.takeOver && (
                              <IconButton
                                icon={UserCheck}
                                label={labelWith`Take over ${say(personCalled(h.name, h.owner))}`}
                                tooltip="Take over"
                                onClick={() => takeOver(h)}
                              />
                            )
                          )}
                          <IconButton
                            icon={Trash2}
                            label={labelWith`Delete ${say(personCalled(h.name, h.owner))}`}
                            tooltip="Delete"
                            tone="danger"
                            onClick={() => remove(h)}
                          />
                        </>
                      )}
                    </Row>
                    {editing === h.key && (
                      <HookEditor
                        initial={{
                          name: h.name,
                          channel: h.channel,
                          kind: h.avatar.kind,
                          color: h.avatar.color ?? DEFAULT_COLOR,
                        }}
                        channels={channels}
                        busy={busy}
                        submit={update(h)}
                        submitLabel="Save"
                        onCancel={() => setEditing(null)}
                      />
                    )}
                  </Surface>
                </li>
              )
            )}
          </Stack>
        )}
      </section>
    </Stack>
  )
}

interface OutForm {
  name: string
  url: string
  events: string[]
}

function OutEditor({
  initial,
  urlHidden = false,
  busy,
  submit,
  submitLabel,
  onCancel,
}: {
  initial: OutForm
  urlHidden?: boolean
  busy: boolean
  submit: (f: OutForm) => Promise<string | null>
  submitLabel: string
  onCancel: () => void
}) {
  const [form, setForm] = useState(initial)
  const [error, setError] = useState<string | null>(null)
  const toggle = (key: string) =>
    setForm(f => ({
      ...f,
      events: f.events.includes(key) ? f.events.filter(e => e !== key) : [...f.events, key],
    }))
  const save = async () => {
    const problem =
      nameProblem(form.name) ?? (urlHidden && !form.url.trim() ? null : urlProblem(form.url))
    if (problem) {
      setError(problem)
      return
    }
    if (!form.events.length) {
      setError('Choose at least one event')
      return
    }
    setError(await submit(form))
  }
  return (
    <Surface pad="md" gap="md" tone="base">
      <Stack as="label" gap="2xs">
        <span className="text-sm text-on-surface-variant">Name</span>
        <input
          value={form.name}
          maxLength={80}
          onChange={e => setForm({ ...form, name: e.target.value })}
          placeholder="Moderation log"
          className={`${fieldCls} text-on-surface`}
        />
      </Stack>
      <Stack as="label" gap="2xs">
        <span className="text-sm text-on-surface-variant">URL</span>
        <input
          value={form.url}
          type="url"
          inputMode="url"
          onChange={e => setForm({ ...form, url: e.target.value })}
          placeholder={urlHidden ? 'Keep the current URL' : 'https://example.com/hooks/chat'}
          className={`${fieldCls} text-on-surface`}
        />
        {urlHidden && (
          <span className="text-xs text-on-surface-variant">
            Only the owner sees the whole URL. Leave this empty to keep it.
          </span>
        )}
      </Stack>
      <Stack as="fieldset" gap="2xs">
        <legend className="text-sm text-on-surface-variant">Events</legend>
        <Grid cols={{ base: 1, sm: 2 }} gap="2xs">
          {OUTGOING_EVENTS.map(e => (
            <Row as="label" key={e.key} gap="sm" text="sm" ink="strong" look="min-h-9">
              <input
                type="checkbox"
                checked={form.events.includes(e.key)}
                onChange={() => toggle(e.key)}
                className="h-4 w-4 accent-primary"
              />
              {e.label}
            </Row>
          ))}
        </Grid>
      </Stack>
      <p className="text-xs text-on-surface-variant">
        Events include only channels its owner can see. Each request is signed with a secret you get
        once.
      </p>
      <FieldError message={error} />
      <Row gap="sm" justify="end">
        <Button size="md" onClick={onCancel}>
          Cancel
        </Button>
        <Button variant="filled" size="md" disabled={busy} onClick={() => void save()}>
          {submitLabel}
        </Button>
      </Row>
    </Surface>
  )
}

// Taking over someone else's webhook: its owner's URL path is never shown, so the new owner
// types the whole destination URL.
function TakeoverForm({
  hook,
  host,
  kind,
  busy,
  submit,
  onCancel,
}: {
  hook: OutgoingWebhook
  host: string
  kind: 'on' | 'secret'
  busy: boolean
  submit: (url: string) => Promise<string | null>
  onCancel: () => void
}) {
  const [url, setUrl] = useState('')
  const [error, setError] = useState<string | null>(null)
  const go = async () => {
    const problem = takeoverUrlProblem(url)
    if (problem) return setError(problem)
    setError(await submit(url.trim()))
  }
  return (
    <Surface role="group" aria-label={`Take over ${hook.name}`} pad="md" gap="md" tone="base">
      <p className="text-sm text-on-surface">
        {kind === 'on'
          ? `Turn on ${hook.name}? `
          : `Make a new secret for ${hook.name}? Requests are signed with it from now on. `}
        {OWNER_NOTE} It will then send only what you can see.
      </p>
      <Stack as="label" gap="2xs">
        <span className="text-sm text-on-surface-variant">Destination URL</span>
        <input
          value={url}
          type="url"
          inputMode="url"
          autoFocus
          onChange={e => setUrl(e.target.value)}
          placeholder={`https://${host}/…`}
          className={`${fieldCls} text-on-surface`}
        />
        <span className="text-xs text-on-surface-variant">
          It sends to {host}. Only the owner sees the whole URL, so enter it in full.
        </span>
      </Stack>
      <FieldError message={error} />
      <Row gap="sm" justify="end">
        <Button size="md" onClick={onCancel}>
          Cancel
        </Button>
        <Button variant="filled" size="md" disabled={busy} onClick={() => void go()}>
          {kind === 'on' ? 'Turn on' : 'Make new secret'}
        </Button>
      </Row>
    </Surface>
  )
}

const statusCls: Record<Delivery['status'], string> = {
  delivered: 'bg-status-green',
  pending: 'bg-tertiary',
  failed: 'bg-error',
}

function DeliveryNote({ children }: { children: ReactNode }) {
  return (
    <Surface pad="sm" inset="bar" tone="plain">
      <p className="text-xs text-on-surface-variant">{children}</p>
    </Surface>
  )
}

function DeliveryLog({ server, hook }: { server: string; hook: number }) {
  const account = useAccount()
  const [list, setList] = useState<Delivery[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const load = useCallback(() => {
    sendTo(account, ask.listDeliveries(server, hook))
      .then(setList)
      .catch((e: unknown) => setError(errorText(e)))
  }, [server, hook])
  useEffect(() => {
    load()
    const id = time().every(5000, load)
    return () => id()
  }, [load])
  if (error) return <FieldError message={error} />
  if (list === null) return <DeliveryNote>Loading…</DeliveryNote>
  if (list.length === 0) return <DeliveryNote>No deliveries yet.</DeliveryNote>
  return (
    <Surface as="ul" pad="sm" gap="3xs" tone="base" radius="lg">
      {list.map(d => (
        <Row as="li" key={d.id} gap="sm" wrap>
          <span
            title={d.status}
            aria-label={d.status}
            className={`h-2 w-2 shrink-0 rounded-full ${statusCls[d.status]}`}
          />
          <span className="min-w-0 flex-1 truncate text-xs text-on-surface sm:w-28 sm:flex-none">
            {eventLabel(d.event)}
          </span>
          <span className="order-last basis-full truncate text-xs text-on-surface-variant sm:order-none sm:min-w-0 sm:flex-1 sm:basis-auto">
            {deliveryText(d)}
          </span>
          <span
            {...tooltipText(fullTimeOf(d.created_at))}
            className="shrink-0 text-xs text-on-surface-variant"
          >
            {ago(d.created_at)}
          </span>
        </Row>
      ))}
    </Surface>
  )
}

function Outgoing({ server }: { server: string }) {
  const say = useNameLabels()
  const account = useAccount()
  const {
    lifetime: { inSession },
  } = account
  const { label } = useInstanceLabel()
  const askConfirm = useStore(s => s.askConfirm)
  const showToast = useStore(s => s.showToast)
  const me = useStore(s => s.me?.username)
  const [data, setData] = useState<OutgoingList | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [creating, setCreating] = useState(false)
  const [editing, setEditing] = useState<number | null>(null)
  const [log, setLog] = useState<number | null>(null)
  const [secret, setSecret] = useState<{ name: string; value: string } | null>(null)
  const [taking, setTaking] = useState<{ id: number; kind: 'on' | 'secret' } | null>(null)

  const load = useCallback(() => {
    sendTo(account, ask.listOutgoing(server))
      .then(setData)
      .catch((e: unknown) => setError(errorText(e)))
  }, [server])
  useEffect(load, [load])

  const run = async (job: () => Promise<unknown>): Promise<string | null> => {
    setBusy(true)
    try {
      await job()
      load()
      return null
    } catch (e) {
      return errorText(e)
    } finally {
      setBusy(false)
    }
  }

  const create = (f: OutForm) =>
    run(async () => {
      const made = await sendTo(
        account,
        ask.createOutgoing(server, {
          name: f.name.trim(),
          url: f.url.trim(),
          events: f.events,
        })
      )
      setCreating(false)
      setSecret({ name: made.name, value: made.secret })
    })

  const save = (hook: OutgoingWebhook, f: OutForm) =>
    run(async () => {
      await sendTo(
        account,
        ask.updateOutgoing(server, hook.id, {
          name: f.name.trim(),
          url: outgoingUrl(hook, f.url),
          events: f.events,
        })
      )
      setEditing(null)
    })

  const update = (hook: OutgoingWebhook) => (f: OutForm) => {
    if (!outgoingReach(hook, f) || !takesOver(hook.creator, me)) return save(hook, f)
    if (outgoingUrl(hook, f.url) === undefined) return Promise.resolve(TAKEOVER_URL)
    return new Promise<string | null>(resolve =>
      askConfirm({
        title: 'Change outgoing webhook',
        body: `Change where ${hook.name} sends events? ${OWNER_NOTE} It will then send only what you can see.`,
        confirm: 'Save',
        action: () => void save(hook, f).then(resolve),
      })
    )
  }

  const flip = (hook: OutgoingWebhook) =>
    void run(() =>
      sendTo(account, ask.updateOutgoing(server, hook.id, { enabled: !hook.enabled }))
    ).then(setError)

  const toggle = (hook: OutgoingWebhook) =>
    hook.enabled || !takesOver(hook.creator, me)
      ? flip(hook)
      : setTaking({ id: hook.id, kind: 'on' })

  const takeOver = (hook: OutgoingWebhook, kind: 'on' | 'secret', url: string) =>
    run(async () => {
      if (kind === 'on')
        await sendTo(account, ask.updateOutgoing(server, hook.id, { enabled: true, url }))
      else {
        const made = await sendTo(account, ask.resetOutgoingSecret(server, hook.id, url))
        setSecret({ name: made.name, value: made.secret })
      }
      setTaking(null)
    })

  const test = (hook: OutgoingWebhook) => {
    const queued = inSession(showToast)
    void run(async () => {
      await sendTo(account, ask.testOutgoing(server, hook.id))
      setLog(hook.id)
      queued('Test event queued')
    }).then(setError)
  }

  const newSecret = (hook: OutgoingWebhook) =>
    takesOver(hook.creator, me)
      ? setTaking({ id: hook.id, kind: 'secret' })
      : askConfirm({
          title: 'New signing secret',
          body: `Make a new secret for ${hook.name}? Requests are signed with it from now on.`,
          confirm: 'Make new secret',
          action: () =>
            void sendTo(account, ask.resetOutgoingSecret(server, hook.id))
              .then(made => {
                setSecret({ name: made.name, value: made.secret })
                load()
              })
              .catch((e: unknown) => setError(errorText(e))),
        })

  const remove = (hook: OutgoingWebhook) =>
    askConfirm({
      title: 'Delete outgoing webhook',
      body: `Delete ${hook.name}? Pending deliveries are dropped.`,
      confirm: 'Delete',
      action: () =>
        void sendTo(account, ask.deleteOutgoing(server, hook.id))
          .then(load)
          .catch((e: unknown) => setError(errorText(e))),
    })

  if (data === null)
    return error ? (
      <FieldError message={error} />
    ) : (
      <Surface pad="sm" inset="bar" tone="plain">
        <p className="text-sm text-on-surface-variant">Loading…</p>
      </Surface>
    )
  const hostOf = (url: string) => {
    try {
      return new URL(url).host
    } catch {
      return url
    }
  }
  return (
    <Stack gap="2xl">
      <Stack gap="md">
        <p className="text-sm text-on-surface-variant">
          Outgoing webhooks send events from this server to a URL you choose, as signed JSON.
        </p>
        {!data.available && (
          <Surface pad="md" tone="base" radius="lg">
            <p className="text-sm text-on-surface-variant">
              Outgoing webhooks are turned off on <Name of={instanceName(label)} />. Nothing is sent
              until an instance admin turns them on.
            </p>
          </Surface>
        )}
        {secret && (
          <SecretBox
            label={`Signing secret of ${secret.name}`}
            value={secret.value}
            note="Copy it now: it is shown only once. Check X-Webhook-Signature: sha256= plus the HMAC-SHA256 of the X-Webhook-Timestamp, a dot and the raw body. Reject timestamps more than 5 minutes off. X-Webhook-Delivery stays the same across retries."
            onDone={() => setSecret(null)}
          />
        )}
        <FieldError message={error} />
        {data.available &&
          (creating ? (
            <OutEditor
              initial={{ name: '', url: '', events: ['message.created'] }}
              busy={busy}
              submit={create}
              submitLabel="Create"
              onCancel={() => setCreating(false)}
            />
          ) : (
            <Button
              variant="filled"
              size="md"
              icon={Plus}
              onClick={() => setCreating(true)}
              disabled={data.webhooks.length >= OUTGOING_MAX}
              title={data.webhooks.length >= OUTGOING_MAX ? 'At most 10 per server' : undefined}
              place="self-start"
            >
              New outgoing webhook
            </Button>
          ))}
      </Stack>
      <section>
        <p className={sectionCls}>Outgoing webhooks</p>
        {data.webhooks.length === 0 ? (
          <Surface pad="sm" inset="bar" tone="plain">
            <p className="text-sm text-on-surface-variant">None yet.</p>
          </Surface>
        ) : (
          <Stack as="ul" gap="2xs">
            {data.webhooks.map(h => (
              <li key={h.id} className="rounded-xl hover:bg-surface-container">
                <Surface pad="sm" gap="sm" tone="plain">
                  <Row gap="sm">
                    <span
                      title={h.enabled ? 'On' : 'Off'}
                      className={`h-2.5 w-2.5 shrink-0 rounded-full ${h.enabled ? 'bg-status-green' : 'bg-outline'}`}
                    />
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-sm font-medium text-on-surface">
                        <Masked text={h.name} by={h.creator?.username} />
                      </p>
                      <p
                        className="truncate text-xs text-on-surface-variant"
                        title={h.url_hidden ? `${h.url} (path hidden)` : h.url}
                      >
                        {hostOf(h.url)} · {h.events.map(eventLabel).join(', ')}
                      </p>
                      {h.creator && <CreatorNote creator={h.creator} />}
                    </div>
                    <IconButton
                      icon={Power}
                      label={
                        h.enabled
                          ? labelWith`Turn off ${say(personCalled(h.name, h.creator?.username))}`
                          : labelWith`Turn on ${say(personCalled(h.name, h.creator?.username))}`
                      }
                      tooltip={h.enabled ? 'Turn off' : 'Turn on'}
                      pressed={h.enabled}
                      disabled={busy || (!h.enabled && !data.available)}
                      onClick={() => toggle(h)}
                    />
                    <IconButton
                      icon={Send}
                      label={labelWith`Send a test event to ${say(personCalled(h.name, h.creator?.username))}`}
                      tooltip="Send test event"
                      disabled={busy || !h.enabled || !data.available}
                      onClick={() => test(h)}
                    />
                    <IconButton
                      icon={Pencil}
                      label={labelWith`Edit ${say(personCalled(h.name, h.creator?.username))}`}
                      tooltip="Edit"
                      onClick={() => setEditing(editing === h.id ? null : h.id)}
                    />
                    <IconButton
                      icon={KeyRound}
                      label={labelWith`New secret for ${say(personCalled(h.name, h.creator?.username))}`}
                      tooltip="New secret"
                      onClick={() => newSecret(h)}
                    />
                    <IconButton
                      icon={Trash2}
                      label={labelWith`Delete ${say(personCalled(h.name, h.creator?.username))}`}
                      tooltip="Delete"
                      tone="danger"
                      onClick={() => remove(h)}
                    />
                  </Row>
                  {h.disabled_at !== null && !h.enabled && (
                    <Surface pad="sm" tone="error" radius="md">
                      <p className="text-xs text-on-error-container">
                        {h.disabled_reason === 'owner'
                          ? `Turned off ${ago(h.disabled_at)}: its owner is no longer in this server. Turning it back on makes you the owner.`
                          : `Turned off ${ago(h.disabled_at)} after 10 failed deliveries in a row. Check the URL, then turn it back on.`}
                      </p>
                    </Surface>
                  )}
                  {taking?.id === h.id && (
                    <TakeoverForm
                      hook={h}
                      host={hostOf(h.url)}
                      kind={taking.kind}
                      busy={busy}
                      submit={url => takeOver(h, taking.kind, url)}
                      onCancel={() => setTaking(null)}
                    />
                  )}
                  {editing === h.id && (
                    <OutEditor
                      initial={{ name: h.name, url: h.url_hidden ? '' : h.url, events: h.events }}
                      urlHidden={h.url_hidden}
                      busy={busy}
                      submit={update(h)}
                      submitLabel="Save"
                      onCancel={() => setEditing(null)}
                    />
                  )}
                  <Button
                    icon={log === h.id ? ChevronUp : ChevronDown}
                    onClick={() => setLog(log === h.id ? null : h.id)}
                    aria-expanded={log === h.id}
                    place="self-start"
                  >
                    Recent deliveries
                  </Button>
                  {log === h.id && <DeliveryLog server={server} hook={h.id} />}
                </Surface>
              </li>
            ))}
          </Stack>
        )}
        {data.webhooks.length > 0 && (
          <Surface pad="sm" inset="bar" tone="plain">
            <p className="text-xs text-on-surface-variant">
              Failed deliveries are retried 5 times over about 40 minutes. The log keeps status
              codes and timings for 7 days.
            </p>
          </Surface>
        )}
      </section>
    </Stack>
  )
}

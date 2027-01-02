'use client'
import { policyOf, siteDefaults } from '../lib/policy'
import { tooltipText } from '../lib/controls'

import { Covered } from './covered'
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
  Ellipsis,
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
  deliveryText,
  eventLabel,
  nameProblem,
  outgoingReach,
  outgoingUrl,
  TAKEOVER_URL,
  takeoverUrlProblem,
  urlProblem,
  type Delivery,
} from '../lib/webhooks'
import { AvatarPicker } from './avatar_picker'
import { UserAvatar } from './user_avatar'
import { Button, IconButton, Tab, CheckRow, Select, TextField } from './controls'
import { Grid, Row, Stack, Surface } from './layout'
import { Dialog, FieldError, Masked, sectionCls, DialogActions } from './ui'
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
import {
  outgoingWebhooks,
  type OutForm,
  type OutList,
  type OutRow,
  type OutSecret,
  type PlaceOutgoing,
} from '../lib/place/outgoing_webhooks'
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

function HookActions({ children }: { children: ReactNode }) {
  return (
    <Row gap="2xs" wrap justify="end" place="ml-auto max-w-full" data-icon-actions="">
      {children}
    </Row>
  )
}

function Webhooks({ server }: { server: string }) {
  const openDialog = useStore(s => s.openDialog)
  const [tab, setTab] = useState<Tab>('incoming')
  const back = () => openDialog({ kind: 'server_settings', server, section: 'integrations' })
  return (
    <Dialog full title="Webhooks" onClose={back}>
      <Stack gap="lg">
        <div className="rounded-full bg-surface-container">
          <Surface pad="2xs" tone="plain">
            <Row role="tablist" aria-label="Webhook direction" gap="2xs" wrap>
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
      <Select
        surface="high"
        value={value ?? ''}
        onChange={e => onChange(e.target.value)}
        named="outside"
      >
        {channels.map(c => (
          <option key={c.key} value={c.key}>
            #{c.name}
          </option>
        ))}
      </Select>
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
        <TextField
          value={form.name}
          maxLength={80}
          onChange={e => setForm({ ...form, name: e.target.value })}
          placeholder="Deploy bot"
          named="outside"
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
  const blocked = useStore(
    s =>
      policyOf(s)?.values.incoming_webhooks === false && siteDefaults(s).incoming_webhooks !== false
  )
  if (isUnsupported(hooks)) return null
  return <IncomingList hooks={hooks} restricted={place.kind === 'hostedServer' && blocked} />
}

function IncomingList({ hooks, restricted }: { hooks: PlaceWebhooks; restricted: boolean }) {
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
        {restricted && (
          <p className="text-sm text-on-surface-variant">
            Creating and editing incoming webhooks is off for your account.
          </p>
        )}
        {!editable ? (
          <p className="text-xs text-on-surface-variant">
            Only members who manage webhooks can change these.
          </p>
        ) : creating && !restricted ? (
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
            disabled={restricted || channels.length === 0}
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
                    <IconButton
                      icon={Trash2}
                      label="Remove follow"
                      tone="danger"
                      onClick={() => remove(h)}
                    />
                  </Row>
                </Surface>
              ) : (
                <li
                  key={h.key}
                  data-webhook={h.name}
                  className="rounded-xl hover:bg-surface-raised"
                  {...(editable && hooks.menu ? longPress((x, y) => hooks.menu?.(h, x, y)) : {})}
                >
                  <Surface pad="sm" gap="sm" tone="plain">
                    <Row gap="sm" wrap>
                      <UserAvatar person={pictured(h.seed, h.avatar, 'webhook')} size={32} />
                      <div className="min-w-0 grow basis-32">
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
                            {h.application && (
                              <span className="truncate text-xs text-on-surface-variant">
                                through <Masked text={h.application} />
                              </span>
                            )}
                          </Row>
                        )}
                      </div>
                      {editable && (
                        <HookActions>
                          <IconButton
                            icon={Pencil}
                            label={labelWith`Edit ${say(personCalled(h.name, h.owner))}`}
                            tooltip="Edit"
                            disabled={restricted}
                            onClick={() => setEditing(editing === h.key ? null : h.key)}
                          />
                          {h.mine ? (
                            <IconButton
                              icon={KeyRound}
                              label={labelWith`New URL for ${say(personCalled(h.name, h.owner))}`}
                              tooltip="New URL"
                              disabled={restricted}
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
                        </HookActions>
                      )}
                    </Row>
                    {!restricted && editing === h.key && (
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

function OutEditor({
  choices,
  initial,
  urlHidden = false,
  busy,
  submit,
  submitLabel,
  onCancel,
}: {
  choices: PlaceOutgoing['events']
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
        <TextField
          value={form.name}
          maxLength={80}
          onChange={e => setForm({ ...form, name: e.target.value })}
          placeholder="Moderation log"
          named="outside"
        />
      </Stack>
      <Stack as="label" gap="2xs">
        <span className="text-sm text-on-surface-variant">URL</span>
        <TextField
          value={form.url}
          type="url"
          inputMode="url"
          onChange={e => setForm({ ...form, url: e.target.value })}
          placeholder={urlHidden ? 'Keep the current URL' : 'https://example.com/hooks/chat'}
          named="outside"
        />
        {urlHidden && (
          <span className="text-xs text-on-surface-variant">
            Only the owner sees the whole URL. Leave this empty to keep it.
          </span>
        )}
      </Stack>
      <Stack as="fieldset" gap="2xs">
        <legend className="text-sm text-on-surface-variant">Events</legend>
        <Grid cols={{ base: 1, sm: 2 }} gap="none">
          {choices.map(e => (
            <CheckRow
              key={e.key}
              checked={form.events.includes(e.key)}
              onChange={() => toggle(e.key)}
              label={e.label}
            />
          ))}
        </Grid>
      </Stack>
      <p className="text-xs text-on-surface-variant">
        Events include only channels its owner can see. Each request is signed with a secret you get
        once.
      </p>
      <FieldError message={error} />
      <DialogActions onCancel={onCancel} size="md">
        <Button variant="filled" size="md" disabled={busy} onClick={() => void save()}>
          {submitLabel}
        </Button>
      </DialogActions>
    </Surface>
  )
}

// Taking over someone else's webhook: its owner's URL path is never shown, so the new owner
// types the whole destination URL.
function TakeoverForm({
  row,
  host,
  kind,
  note,
  busy,
  submit,
  onCancel,
}: {
  row: OutRow
  host: string
  kind: 'on' | 'secret'
  note: string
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
    <Surface role="group" aria-label={`Take over ${row.name}`} pad="md" gap="md" tone="base">
      <p className="text-sm text-on-surface">
        {kind === 'on'
          ? `Turn on ${row.name}? `
          : `Make a new secret for ${row.name}? Requests are signed with it from now on. `}
        {note}
      </p>
      <Stack as="label" gap="2xs">
        <span className="text-sm text-on-surface-variant">Destination URL</span>
        <TextField
          value={url}
          type="url"
          inputMode="url"
          autoFocus
          onChange={e => setUrl(e.target.value)}
          placeholder={host ? `https://${host}/…` : 'https://example.com/hooks/chat'}
          named="outside"
        />
        <span className="text-xs text-on-surface-variant">
          {host
            ? `It sends to ${host}. Only the owner sees the whole URL, so enter it in full.`
            : 'Only its owner sees where it sends, so enter the URL in full.'}
        </span>
      </Stack>
      <FieldError message={error} />
      <DialogActions onCancel={onCancel} size="md">
        <Button variant="filled" size="md" disabled={busy} onClick={() => void go()}>
          {kind === 'on' ? 'Turn on' : 'Make new secret'}
        </Button>
      </DialogActions>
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

function DeliveryLog({ hooks, hook }: { hooks: PlaceOutgoing; hook: string }) {
  const [list, setList] = useState<Delivery[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const load = useCallback(() => {
    hooks
      .deliveries(hook)
      .then(setList)
      .catch((e: unknown) => setError(errorText(e)))
  }, [hooks, hook])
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
  return <OutgoingSection place={HostedServer.open(useAccount(), server)} />
}

// The outgoing webhooks of a server or a room.
export function OutgoingSection({ place }: { place: HostedServer | P2pRoom }) {
  const hooks = featureAt(outgoingWebhooks, place)
  const blocked = useStore(
    s =>
      policyOf(s)?.values.outgoing_webhooks === false && siteDefaults(s).outgoing_webhooks !== false
  )
  if (isUnsupported(hooks)) return null
  return <OutgoingList hooks={hooks} restricted={place.kind === 'hostedServer' && blocked} />
}

function OutgoingList({ hooks, restricted }: { hooks: PlaceOutgoing; restricted: boolean }) {
  const say = useNameLabels()
  const account = useAccount()
  const {
    lifetime: { inSession },
  } = account
  const { label } = useInstanceLabel()
  const askConfirm = useStore(s => s.askConfirm)
  const showToast = useStore(s => s.showToast)
  const facts = useLive(hooks.facts)
  const [data, setData] = useState<OutList | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [creating, setCreating] = useState(false)
  const [editing, setEditing] = useState<string | null>(null)
  const [log, setLog] = useState<string | null>(null)
  const [secret, setSecret] = useState<OutSecret | null>(null)
  const [taking, setTaking] = useState<{ key: string; kind: 'on' | 'secret' } | null>(null)

  const load = useCallback(() => {
    hooks
      .list()
      .then(setData)
      .catch((e: unknown) => setError(errorText(e)))
  }, [hooks])
  useEffect(load, [load, facts.rev])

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
      const made = await hooks.create(f)
      setCreating(false)
      setSecret(made)
    })

  const save = (row: OutRow, f: OutForm) =>
    run(async () => {
      await hooks.update(row, f)
      setEditing(null)
    })

  const before = (row: OutRow) => ({ url: row.url, events: row.events, url_hidden: row.urlHidden })

  const update = (row: OutRow) => (f: OutForm) => {
    if (!row.mine || !outgoingReach(before(row), f) || !row.takesOver) return save(row, f)
    if (outgoingUrl(before(row), f.url) === undefined) return Promise.resolve(TAKEOVER_URL)
    return new Promise<string | null>(resolve =>
      askConfirm({
        title: 'Change outgoing webhook',
        body: `Change where ${row.name} sends events? ${facts.takeNote}`,
        confirm: 'Save',
        action: () => void save(row, f).then(resolve),
      })
    )
  }

  const flip = (row: OutRow) => void run(() => hooks.enable(row, !row.enabled)).then(setError)

  const toggle = (row: OutRow) =>
    row.enabled || !row.takesOver ? flip(row) : setTaking({ key: row.key, kind: 'on' })

  const takeOver = (row: OutRow, kind: 'on' | 'secret', url: string) =>
    run(async () => {
      if (kind === 'on') {
        await hooks.enable(row, true, url)
      } else setSecret(await hooks.newSecret(row, url))
      setTaking(null)
    })

  const test = (row: OutRow) => {
    const queued = inSession(showToast)
    void run(async () => {
      await hooks.test(row)
      setLog(row.key)
      queued('Test event queued')
    }).then(setError)
  }

  const newSecret = (row: OutRow) =>
    row.takesOver
      ? setTaking({ key: row.key, kind: 'secret' })
      : askConfirm({
          title: 'New signing secret',
          body: `Make a new secret for ${row.name}? Requests are signed with it from now on.`,
          confirm: 'Make new secret',
          action: () =>
            void hooks
              .newSecret(row)
              .then(made => {
                setSecret(made)
                load()
              })
              .catch((e: unknown) => setError(errorText(e))),
        })

  const remove = (row: OutRow) =>
    askConfirm({
      title: 'Delete outgoing webhook',
      body: `Delete ${row.name}? Pending deliveries are dropped.`,
      confirm: 'Delete',
      action: () =>
        void hooks
          .remove(row)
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
  const full = data.rows.length >= facts.max
  return (
    <Stack gap="2xl">
      <Stack gap="md">
        <p className="text-sm text-on-surface-variant">{facts.lead}</p>
        {facts.notes.map(note => (
          <p key={note} className="text-xs text-on-surface-variant">
            {note}
          </p>
        ))}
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
        {restricted && (
          <p className="text-sm text-on-surface-variant">
            Creating outgoing webhooks is off for your account.
          </p>
        )}
        {data.available &&
          facts.editable &&
          (creating && !restricted ? (
            <OutEditor
              choices={hooks.events}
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
              disabled={restricted || full}
              place="self-start"
            >
              New outgoing webhook
            </Button>
          ))}
      </Stack>
      <section>
        <p className={sectionCls}>Outgoing webhooks</p>
        {data.rows.length === 0 ? (
          <Surface pad="sm" inset="bar" tone="plain">
            <p className="text-sm text-on-surface-variant">None yet.</p>
          </Surface>
        ) : (
          <Stack as="ul" gap="2xs">
            {data.rows.map(h => {
              const called = say(personCalled(h.name, h.creator?.username))
              const on = h.mine && h.enabled
              return (
                <li
                  key={h.key}
                  data-out-webhook={h.key}
                  className="rounded-xl hover:bg-surface-raised"
                  {...(hooks.menu && facts.editable
                    ? longPress((x, y) => hooks.menu?.(h, x, y))
                    : {})}
                >
                  <Surface pad="sm" gap="sm" tone="plain">
                    <Row gap="sm" wrap>
                      <span
                        title={on ? 'On' : 'Off'}
                        className={`h-2.5 w-2.5 shrink-0 rounded-full ${on ? 'bg-status-green' : 'bg-outline'}`}
                      />
                      <div className="min-w-0 grow basis-32">
                        <p className="truncate text-sm font-medium text-on-surface">
                          <Masked text={h.name} by={h.creator?.username} />
                        </p>
                        <p
                          className="truncate text-xs text-on-surface-variant"
                          title={
                            h.url ? (h.urlHidden ? `${h.url} (path hidden)` : h.url) : undefined
                          }
                        >
                          {[h.url ? hostOf(h.url) : null, h.events.map(eventLabel).join(', ')]
                            .filter(Boolean)
                            .join(' · ')}
                        </p>
                        {h.creator ? (
                          <CreatorNote creator={h.creator} />
                        ) : (
                          h.by && (
                            <p className="truncate text-xs text-on-surface-variant">
                              Kept by <Name of={h.by} />
                            </p>
                          )
                        )}
                      </div>
                      {facts.editable && (
                        <HookActions>
                          <IconButton
                            icon={Power}
                            label={
                              on
                                ? labelWith`Turn off ${called}`
                                : h.mine
                                  ? labelWith`Turn on ${called}`
                                  : labelWith`Take over ${called}`
                            }
                            tooltip={on ? 'Turn off' : h.mine ? 'Turn on' : 'Take over'}
                            pressed={on}
                            disabled={busy || (!on && !data.available)}
                            onClick={() => toggle(h)}
                          />
                          {h.mine && (
                            <IconButton
                              icon={Send}
                              label={labelWith`Send a test event to ${called}`}
                              tooltip="Send test event"
                              disabled={busy || !h.enabled || !data.available}
                              onClick={() => test(h)}
                            />
                          )}
                          <IconButton
                            icon={Pencil}
                            label={labelWith`Edit ${called}`}
                            tooltip="Edit"
                            onClick={() => setEditing(editing === h.key ? null : h.key)}
                          />
                          {h.mine && (
                            <IconButton
                              icon={KeyRound}
                              label={labelWith`New secret for ${called}`}
                              tooltip="New secret"
                              onClick={() => newSecret(h)}
                            />
                          )}
                          <IconButton
                            icon={Trash2}
                            label={labelWith`Delete ${called}`}
                            tooltip="Delete"
                            tone="danger"
                            onClick={() => remove(h)}
                          />
                          {hooks.menu && (
                            <IconButton
                              icon={Ellipsis}
                              label={labelWith`More for ${called}`}
                              tooltip="More"
                              onClick={e => {
                                const r = e.currentTarget.getBoundingClientRect()
                                hooks.menu?.(h, r.left, r.bottom)
                              }}
                            />
                          )}
                        </HookActions>
                      )}
                    </Row>
                    {h.disabledAt !== null && !h.enabled && h.mine && (
                      <Surface pad="sm" tone="error" radius="md">
                        <p className="text-xs text-on-error-container">
                          {h.disabledReason === 'owner'
                            ? `Turned off ${ago(h.disabledAt)}: its owner is no longer in this server. Turning it back on makes you the owner.`
                            : `Turned off ${ago(h.disabledAt)} after 10 failed deliveries in a row. Check the URL, then turn it back on.`}
                        </p>
                      </Surface>
                    )}
                    {taking?.key === h.key && (
                      <TakeoverForm
                        row={h}
                        host={h.url ? hostOf(h.url) : ''}
                        kind={taking.kind}
                        note={facts.takeNote}
                        busy={busy}
                        submit={url => takeOver(h, taking.kind, url)}
                        onCancel={() => setTaking(null)}
                      />
                    )}
                    {editing === h.key && (
                      <OutEditor
                        choices={hooks.events}
                        initial={{ name: h.name, url: h.urlHidden ? '' : h.url, events: h.events }}
                        urlHidden={h.urlHidden}
                        busy={busy}
                        submit={update(h)}
                        submitLabel="Save"
                        onCancel={() => setEditing(null)}
                      />
                    )}
                    {h.mine && (
                      <Button
                        icon={log === h.key ? ChevronUp : ChevronDown}
                        onClick={() => setLog(log === h.key ? null : h.key)}
                        aria-expanded={log === h.key}
                        place="self-start"
                      >
                        Recent deliveries
                      </Button>
                    )}
                    {h.mine && log === h.key && <DeliveryLog hooks={hooks} hook={h.key} />}
                  </Surface>
                </li>
              )
            })}
          </Stack>
        )}
        {data.rows.length > 0 && (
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

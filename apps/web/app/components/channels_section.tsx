'use client'

import { PrivateMark } from './channel_marks'
import { automationChannelRefs, ready } from '../lib/automation'
import { automationsOf, editAutomation, type AutomationsAt } from '../lib/place/automations'
import type { AutomationRow } from '../lib/automation_source'
import { Refreshed, useRequest } from './loaded'
import { useId, useState } from 'react'
import { Clock, Hash, Trash2, Volume2 } from 'lucide-react'
import { enterKey } from '../lib/keys'
import { labelWith } from '../lib/names'
import {
  channelSettings as settingsFeature,
  type ChannelRow,
  type ChannelSettings,
  type ChannelSettingsState,
} from '../lib/place/channel_settings'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { FollowSettingsButtons } from './channel_follows'
import { AnnouncementSettings } from './announcement_settings'
import { ChannelIntake } from './channel_intake'
import { isHosted, type HostedServer, type P2pRoom } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { slowTitle } from '../lib/slowmode'
import { voiceLimitProblem } from '../lib/voice_capacity'
import { useStore } from '../lib/store'
import { useP2p, withP2pIdentity } from '../lib/client/p2p_react'
import { TopicEditor } from './channel_topic'
import { Button, IconButton, CheckRow, TextField, Select } from './controls'
import { Row, Stack, Surface } from './layout'
import { useNameLabels } from './name'
import { ChannelAccess } from './p2p/p2p_server_roles'
import { P2pChannelMemberList } from './p2p/p2p_member_list'
import { HostedRules } from './perm_dialog'
import { MessageTimerField, MessageTimerHelp } from './disappearing'
import { SettingSwitch, SlowmodeField } from './settings_fields'
import { FieldError, Masked } from './ui'
import { notAName } from '../lib/label'

type ChannelPlace = HostedServer | P2pRoom

const Line = ({ children }: { children: string }) => (
  <p className="text-xs text-on-surface-variant">{children}</p>
)

// The permission rules of a channel or a category, as the place keeps them.
function Rules({
  place,
  channel,
  category,
  changed,
}: {
  place: ChannelPlace
  channel?: string
  category?: string
  changed: () => void
}) {
  return isHosted(place) ? (
    <HostedPlaceRules
      server={place.server}
      channel={channel}
      category={category}
      changed={changed}
    />
  ) : (
    <PeerRules room={place.room} channel={channel} category={category} />
  )
}

function HostedPlaceRules({
  server,
  channel,
  category,
  changed,
}: {
  server: string
  channel?: string
  category?: string
  changed: () => void
}) {
  const detail = useStore(s => s.servers[server])
  const c = detail?.channels.find(x => String(x.id) === channel)
  const cat = detail?.categories?.find(x => String(x.id) === category)
  if (c) return <HostedRules server={server} target={{ channel: c }} refresh={changed} />
  return cat ? <HostedRules server={server} target={{ category: cat }} refresh={changed} /> : null
}

function PeerRulesBody({
  room,
  channel,
  category,
}: {
  room: string
  channel?: string
  category?: string
}) {
  const v = useP2p(s => s.servers[room])
  if (!v) return null
  const c = v.channels.find(x => x.id === channel)
  const cat = v.categories.find(x => x.id === category)
  return c || cat ? <ChannelAccess v={v} c={c} cat={cat} /> : null
}

const PeerRules = withP2pIdentity(PeerRulesBody)

// Who sees a private P2P channel in its member list.
function PeerMembersBody({ room, channel }: { room: string; channel: string }) {
  const v = useP2p(s => s.servers[room])
  const c = v?.channels.find(x => x.id === channel)
  return v && c ? <P2pChannelMemberList v={v} c={c} /> : null
}

const PeerMembers = withP2pIdentity(PeerMembersBody)

function NameField({
  settings,
  row,
  state,
}: {
  settings: ChannelSettings
  row: ChannelRow
  state: ChannelSettingsState
}) {
  const [text, setText] = useState(row.name)
  const [error, setError] = useState<string | null>(null)
  const trimmed = text.trim()
  const dirty = trimmed !== '' && trimmed !== row.name
  const label = row.kind === 'voice' ? row.name : `#${row.name}`
  return (
    <>
      <TextField
        value={text}
        disabled={!state.canManage}
        maxLength={state.nameMax}
        onChange={e => setText(e.target.value)}
        onKeyDown={e => {
          if (enterKey(e) && dirty) void settings.rename(row.key, trimmed).then(setError)
        }}
        label={notAName(`Name of ${label}`)}
        labelShown={false}
      />
      {dirty && (
        <Button onClick={() => void settings.rename(row.key, trimmed).then(setError)}>
          Rename
        </Button>
      )}
      {error && <span className="basis-full text-xs text-error">{error}</span>}
    </>
  )
}

function ParticipantLimit({
  current,
  max,
  save,
}: {
  current: number
  max: number
  save: (limit: number) => Promise<string | null>
}) {
  const id = useId()
  const [text, setText] = useState(String(current))
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const value = text === '' ? NaN : Number(text)
  const problem = voiceLimitProblem(value, max)
  const change = !busy && !problem && value !== current
  return (
    <Stack gap="2xs">
      <Row
        as="form"
        gap="sm"
        wrap
        onSubmit={async e => {
          e.preventDefault()
          if (!change) return
          setBusy(true)
          setError(await save(value))
          setBusy(false)
        }}
      >
        <label htmlFor={id} className="text-sm">
          Participant limit
        </label>
        <TextField
          width={24}
          id={id}
          type="number"
          inputMode="numeric"
          min={0}
          max={max}
          step={1}
          value={text}
          disabled={busy}
          aria-invalid={!!(problem ?? error)}
          aria-describedby={`${id}-hint${problem || error ? ` ${id}-error` : ''}`}
          onChange={e => {
            setText(e.target.value)
            setError(null)
          }}
          size="sm"
          fill={false}
          named="outside"
        />
        <Button type="submit" disabled={!change}>
          Save limit
        </Button>
      </Row>
      <p id={`${id}-hint`} className="text-xs text-on-surface-variant">
        0 means no limit. Maximum {max}.
      </p>
      <FieldError id={`${id}-error`} message={problem ?? error} />
    </Stack>
  )
}

function ChannelCard({
  place,
  settings,
  row,
  state,
  users,
}: {
  place: ChannelPlace
  settings: ChannelSettings
  row: ChannelRow
  state: ChannelSettingsState
  users?: AutomationRow[]
}) {
  const say = useNameLabels()
  const [rules, setRules] = useState(false)
  const [topic, setTopic] = useState(false)
  const openFeatures = () => {
    if (isHosted(place)) {
      place.account.store.getState().openDialog({
        kind: 'channel_features',
        server: place.server,
        channel: Number(row.key),
        fromSettings: true,
      })
    } else {
      place.app.p2p.openDialog({
        kind: 'channel_features',
        room: place.room,
        ch: row.key,
        fromSettings: true,
      })
    }
  }
  const voice = row.kind === 'voice'
  const label = voice ? row.name : `#${row.name}`
  return (
    <Surface data-channel-row={row.name} pad="md" gap="md" tone="base" radius="lg">
      <Row gap="sm" wrap>
        {voice ? (
          <Volume2 size={16} className="shrink-0 text-on-surface-variant" />
        ) : (
          <Hash size={16} className="shrink-0 text-on-surface-variant" />
        )}
        {row.private && <PrivateMark muted />}
        {row.slow > 0 && !voice && !state.slowmode && (
          <span
            title={slowTitle(row.slow)}
            aria-label={slowTitle(row.slow)}
            role="img"
            className="flex shrink-0 text-on-surface-variant"
          >
            <Clock size={14} />
          </span>
        )}
        <NameField key={row.name} settings={settings} row={row} state={state} />
        {row.deletable && (
          <IconButton
            icon={Trash2}
            label={labelWith`Delete ${say.covered(label, 'this channel', state.own)}`}
            tone="error"
            size="sm"
            onClick={() => settings.remove(row.key)}
          />
        )}
      </Row>
      {state.canManage && (
        <Row gap="sm" wrap>
          {row.sensitive !== null && (
            <CheckRow
              checked={row.sensitive}
              onChange={() => settings.setSensitive(row.key, !row.sensitive)}
              label="Sensitive channel"
              place="w-fit"
            />
          )}
          {state.slowmode && !voice && (
            <SlowmodeField current={row.slow} onApply={n => settings.setSlowmode(row.key, n)} />
          )}
          <Button onClick={() => setTopic(!topic)} aria-expanded={topic}>
            {topic ? 'Hide topic' : 'Topic'}
          </Button>
          {state.inSettings && <Button onClick={openFeatures}>Features</Button>}
          <Button onClick={() => setRules(!rules)} aria-expanded={rules}>
            {rules ? 'Hide permissions' : 'Permissions'}
          </Button>
        </Row>
      )}
      {!!users?.length && (
        <Row gap="sm" wrap data-channel-automations>
          <Line>Used by</Line>
          {users.map(a => (
            <Button key={a.id} onClick={editAutomation(place, a.id) ?? undefined}>
              <Masked text={a.name} />
            </Button>
          ))}
        </Row>
      )}
      {!state.canManage && row.topic && <Line>{row.topic}</Line>}
      {!voice && (state.canManage || row.disappearSeconds > 0) && (
        <MessageTimerField
          scope="channel"
          locked={state.canManage ? null : state.locked}
          current={row.disappearSeconds}
          save={seconds => settings.setTimer(row.key, seconds)}
        />
      )}
      {voice && state.canManage && (
        <ParticipantLimit
          key={row.userLimit}
          current={row.userLimit}
          max={state.maxUserLimit}
          save={limit => settings.setUserLimit(row.key, limit)}
        />
      )}
      {row.announcement !== null && state.canManage && (
        <AnnouncementSettings
          announcement={row.announcement}
          autoPublish={row.autoPublish}
          peer={!isHosted(place)}
          change={values => settings.setAnnouncement(row.key, values)}
        />
      )}
      {row.kind === 'text' && (
        <FollowSettingsButtons
          place={place}
          channel={row.key}
          name={row.name}
          announces={row.announcement === true}
        />
      )}
      {row.memberPosts !== null && state.canManage && (
        <ChannelIntake place={place} row={row} settings={settings} max={state.maxFollows} />
      )}
      {row.textOnly !== null && state.canManage && (
        <SettingSwitch
          label="Text-only channel"
          hint="Allow messages and links. Block files and rich forwards."
          value={row.textOnly}
          onChange={value => settings.setTextOnly(row.key, value)}
        />
      )}
      {topic && (
        <TopicEditor
          saved={row.topic}
          max={state.topicMax}
          save={text => settings.setTopic(row.key, text)}
        />
      )}
      {!isHosted(place) && <PeerMembers room={place.room} channel={row.key} />}
      {rules && <Rules place={place} channel={row.key} changed={settings.reread} />}
    </Surface>
  )
}

function CategoryCard({
  place,
  name,
  keyOf,
  synced,
  own,
  changed,
}: {
  place: ChannelPlace
  name: string
  keyOf: string
  synced: number
  own: boolean
  changed: () => void
}) {
  const [open, setOpen] = useState(false)
  return (
    <Surface data-category-row={name} pad="md" gap="sm" tone="base" radius="lg">
      <Row gap="md" wrap lineGap="2xs">
        <span className="min-w-0 grow basis-32 truncate text-sm font-medium">
          <Masked text={name} own={own} />
        </span>
        <span className="text-xs text-on-surface-variant">
          {synced === 1 ? '1 synced channel' : `${synced} synced channels`}
        </span>
        <Button place="ml-auto" onClick={() => setOpen(!open)} aria-expanded={open}>
          {open ? 'Hide permissions' : 'Permissions'}
        </Button>
      </Row>
      {open && <Rules place={place} category={keyOf} changed={changed} />}
    </Surface>
  )
}

function Creators({ settings, state }: { settings: ChannelSettings; state: ChannelSettingsState }) {
  const [category, setCategory] = useState('')
  const [fresh, setFresh] = useState('')
  const [kind, setKind] = useState<'text' | 'voice'>('text')
  return (
    <Stack gap="sm">
      <Row gap="sm" wrap>
        <Select
          value={kind}
          onChange={e => setKind(e.target.value === 'voice' ? 'voice' : 'text')}
          label="New channel type"
          labelShown={false}
        >
          <option value="text">Text</option>
          <option value="voice">Voice</option>
        </Select>
        <TextField
          basis={48}
          value={fresh}
          maxLength={state.nameMax}
          onChange={e => setFresh(e.target.value)}
          placeholder="new-channel"
          label="New channel name"
          labelShown={false}
        />
        <Button
          variant="filled"
          size="md"
          disabled={!fresh.trim()}
          onClick={() => {
            settings.create(fresh.trim(), kind)
            setFresh('')
          }}
        >
          Add channel
        </Button>
      </Row>
      <Row gap="sm" wrap>
        <TextField
          basis={48}
          value={category}
          maxLength={state.nameMax}
          onChange={e => setCategory(e.target.value)}
          placeholder="Category name"
          label="Category name"
          labelShown={false}
        />
        <Button
          variant="filled"
          size="md"
          disabled={!category.trim()}
          onClick={() => {
            settings.createCategory(category.trim())
            setCategory('')
          }}
        >
          Create category
        </Button>
      </Row>
    </Stack>
  )
}

type ByChannel = Map<string, AutomationRow[]>

function ManagedChannels({
  place,
  settings,
  state,
  at,
}: {
  place: ChannelPlace
  settings: ChannelSettings
  state: ChannelSettingsState
  at: AutomationsAt
}) {
  const changed = useLive(at.changed)
  const load = useRequest(async () => {
    const { automations } = await at.source.list()
    const byChannel: ByChannel = new Map()
    if (automations.length) await ready()
    for (const row of automations) {
      for (const ch of automationChannelRefs(row.body)) {
        const list = byChannel.get(ch)
        if (list) list.push(row)
        else byChannel.set(ch, [row])
      }
    }
    return byChannel
  }, [at, changed])
  return (
    <Refreshed load={load} known={new Map()} what="the automations using these channels">
      {(byChannel, notice) => (
        <>
          {notice}
          {state.rows.map(row => (
            <ChannelCard
              key={row.key}
              place={place}
              settings={settings}
              row={row}
              state={state}
              users={byChannel.get(row.key)}
            />
          ))}
        </>
      )}
    </Refreshed>
  )
}

function Body({ place, settings }: { place: ChannelPlace; settings: ChannelSettings }) {
  const state = useLive(settings.state)
  const at = automationsOf(place)
  const manages = useLive(at.manages)
  if (!state.ready) return null
  return (
    <Stack data-channels-section gap="md">
      {state.categories.map(c => (
        <CategoryCard
          key={c.key}
          place={place}
          name={c.name}
          keyOf={c.key}
          synced={c.synced}
          own={state.own}
          changed={settings.reread}
        />
      ))}
      {state.rows.some(r => r.kind === 'text' && (state.canManage || r.disappearSeconds > 0)) && (
        <MessageTimerHelp />
      )}
      {manages && state.inSettings ? (
        <ManagedChannels place={place} settings={settings} state={state} at={at} />
      ) : (
        state.rows.map(r => (
          <ChannelCard key={r.key} place={place} settings={settings} row={r} state={state} />
        ))
      )}
      {state.canManage ? (
        <Creators settings={settings} state={state} />
      ) : (
        state.locked && <Line>{state.locked}</Line>
      )}
      {state.notes.map(n => (
        <Line key={n}>{n}</Line>
      ))}
    </Stack>
  )
}

// The channels and categories of a server or a room in its settings.
export function ChannelsSection({ place }: { place: ChannelPlace }) {
  const here = featureAt(settingsFeature, place)
  return isUnsupported(here) ? null : <Body place={place} settings={here} />
}

// The same list over channels a caller builds (a staff page's copy of a server's details).
export function ChannelsSectionOf({
  place,
  settings,
}: {
  place: ChannelPlace
  settings: ChannelSettings
}) {
  return <Body place={place} settings={settings} />
}

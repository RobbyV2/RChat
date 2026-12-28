'use client'
import { slashTip, sendSlashesAsText } from '../lib/slash_tip'
import { openPalette } from '../lib/palette_store'
import { SNIPPETS_ENABLED } from '../lib/personal/availability'
import { SnippetScope } from './snippets'
import { OwnLoadNotice } from './own_load'

import { Name, useNameLabels } from './name'
import { instanceName, labelWith, unnamed, type Label, type NameLabeller } from '../lib/names'
import { Button, IconButton, TextField, Select } from './controls'
import { PeerCodeButton } from './p2p/peer_code_button'
import { useActorSuffix, usePlaceActor } from './view_actor'
import { useEffect, useRef, useState } from 'react'
import { bindDraftLinks, insertPlace } from '../lib/insert_place'
import { ChartColumn, ShieldAlert } from 'lucide-react'
import { useStore } from '../lib/store'
import { useAccount } from '../lib/client/react'
import { useLive, usePlace } from '../lib/place/react'
import { DmLock } from './e2ee/dm_lock'
import { DmTimerButton, MessageTimerNote } from './disappearing'
import { isHosted } from '../lib/place/place'
import { useCountdown } from '../lib/countdown'
import { Dialog } from './ui'
import { SITE_FILTER_NOTE } from '../lib/home'
import { useHome } from '../lib/home_store'
import { ReplyBar } from './replies'
import { ComposerGate, useGate } from './composer_gate'
import { usePermissionRules } from './use_permission_rules'
import { ForwardBar, LinkClipBar, useForwardClip } from './forwards'
import { ComposerField } from './composer_field'
import { AttachButton, ComposerFiles, pastedFiles } from './composer_files'
import { useCompose } from '../lib/place/use_composer'
import type {
  Compose,
  ComposerList,
  CreatePollTarget,
  ScheduleSelection,
  WriteTo,
} from '../lib/place/composer'
import { CreatePollDialog } from './poll_dialog'
import { RelayPicker } from './relay_settings'
import type { RelayChoice } from '../lib/relays'
import { useInstanceLabel } from './instance_badge'
import { Dock, Row, Stack, Surface } from './layout'
import { ScheduledChip, SendLaterDialog } from './scheduled'

const PRESETS: { label: string; seconds: number | null }[] = [
  { label: '1 hour', seconds: 3600 },
  { label: '1 day', seconds: 86400 },
  { label: '7 days', seconds: 604800 },
  { label: 'Indefinite', seconds: null },
]

const UNITS = [
  { label: 'seconds', mult: 1 },
  { label: 'minutes', mult: 60 },
  { label: 'hours', mult: 3600 },
  { label: 'days', mult: 86400 },
]

function ExpiryDialog({
  onPick,
  onClose,
}: {
  onPick: (seconds: number | null, relay: RelayChoice) => void
  onClose: () => void
}) {
  const prefs = useStore(s => s.relayPrefs)
  const [relay, setRelay] = useState<RelayChoice>(prefs.choice)
  const [amount, setAmount] = useState('')
  const [mult, setMult] = useState(3600)
  const custom = Number(amount)
  const customOk = Number.isFinite(custom) && custom > 0
  return (
    <Dialog title="P2P file expiration" onClose={onClose}>
      <Stack gap="lg">
        <Stack gap="md">
          <p className="text-sm text-on-surface-variant">
            Choose how long the P2P files in this message stay stored in your browser. Others can
            only download them while you are online.
          </p>
          <RelayPicker value={relay} onChange={setRelay} prefs={prefs} />
          <Row gap="sm" align="stretch" wrap>
            {PRESETS.map(p => (
              <Button key={p.label} variant="tonal" onClick={() => onPick(p.seconds, relay)}>
                {p.label}
              </Button>
            ))}
          </Row>
        </Stack>
        <Row gap="sm">
          <TextField
            width={24}
            type="number"
            min={1}
            value={amount}
            onChange={e => setAmount(e.target.value)}
            placeholder="Custom"
            named="outside"
          />
          <Select value={mult} onChange={e => setMult(Number(e.target.value))} named="outside">
            {UNITS.map(u => (
              <option key={u.mult} value={u.mult}>
                {u.label}
              </option>
            ))}
          </Select>
          <Button
            variant="filled"
            size="md"
            disabled={!customOk}
            onClick={() => onPick(Math.round(custom * mult), relay)}
          >
            Send
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

// Said once where the instance filter checks messages, until closed.
function SiteFilterNote() {
  const { home } = useAccount()
  const { label } = useInstanceLabel()
  const owner = useHome(s => s.owner)
  const seen = useHome(s => s.prefs.tips.includes(SITE_FILTER_NOTE))
  if (owner === null || seen) return null
  return (
    <Surface
      data-filter-note
      as="p"
      row
      pad="md"
      inset="chip"
      gap="sm"
      tone="base"
      text="xs"
      ink="muted"
    >
      <ShieldAlert size={14} className="shrink-0" />
      <span className="min-w-0 flex-1">
        <Name of={instanceName(label)} /> filters some words in server messages.
      </span>
      <Button onClick={() => home.hideTip(SITE_FILTER_NOTE)} place="shrink-0">
        Got it
      </Button>
    </Surface>
  )
}

// What a list is called where a sentence names it.
const titleOf = (to: WriteTo, say: NameLabeller): Label =>
  to.what === null
    ? unnamed('')
    : to.what.kind === 'thread'
      ? unnamed('the thread')
      : to.what.kind === 'channel'
        ? labelWith`#${say.covered(to.what.name, 'this channel', to.own)}`
        : to.what.name.kind === 'person'
          ? labelWith`@${say(to.what.name, 'this person')}`
          : say(to.what.name, 'this contact')

const placeholderOf = (to: WriteTo, say: NameLabeller): Label =>
  to.what === null || (say.hiding && to.hidden !== null)
    ? (to.hidden ?? unnamed('Message'))
    : to.what.kind === 'thread'
      ? unnamed('Message thread')
      : labelWith`Message ${titleOf(to, say)}`

// Where a message is written, in whichever place is around: the conversation on screen, or its
// open thread.
export function Composer({ list = 'main' }: { list?: ComposerList }) {
  usePermissionRules()
  const account = useAccount()
  const place = usePlace()
  const compose = useCompose(list)
  const { key, text, replying, slowUntil, poll, to, listKey, filtered, peer } = useLive(
    compose.state
  )
  const { shut } = useGate(compose)
  const { stuck } = useLive(compose.files)
  const later = useLive(compose.later)
  const forwarding = useForwardClip() !== null
  const forwardTo = useLive(compose.forwardTo)
  const linkClip = useStore(s => (s.forwardClip?.kind === 'link' ? s.forwardClip : null))
  const field = useRef<HTMLTextAreaElement>(null)
  const forwardButton = useRef<HTMLButtonElement>(null)
  const say = useNameLabels()
  const suffix = useActorSuffix(usePlaceActor())
  const [tip, setTip] = useState<{
    key: string | null
    text: string
    query: string
    session: AbortSignal
  } | null>(null)
  const [expiryOpen, setExpiryOpen] = useState(false)
  const [pollOpen, setPollOpen] = useState<CreatePollTarget | null>(null)
  const session = account.lifetime.sessionMark()
  const [laterOpen, setLaterOpen] = useState<{
    compose: Compose
    key: string
    session: AbortSignal
    save: ScheduleSelection
  } | null>(null)
  const picking =
    laterOpen?.compose === compose &&
    laterOpen.key === key &&
    laterOpen.session === session &&
    !session.aborted &&
    later.stop === null &&
    !shut
  useEffect(() => {
    if (laterOpen && !picking) setLaterOpen(null)
  }, [laterOpen, picking])
  const slowLeft = useCountdown(shut ? 0 : slowUntil)

  useEffect(() => {
    if (shut || key === null || !field.current) return
    return bindDraftLinks(
      account,
      field.current,
      place && !isHosted(place) ? place.app : null,
      compose.setText,
      () => compose.state.get().key === key && (!place || isHosted(place) || place.app.isCurrent())
    )
  }, [account, compose, key, place, shut])

  useEffect(() => {
    if (key !== null && later.fetched) compose.fetchLater()
  }, [compose, key, later.fetched])

  if (shut) return <ComposerGate compose={compose} list={list} />
  if (key === null) return null
  const draft = () =>
    compose.laterDraft({
      pick: save => setLaterOpen({ compose, key, session, save }),
      busy: pollOpen !== null,
    })

  const hidden = say.hiding && to.hidden !== null
  const insertLink = (href: string) =>
    compose.state.get().key === key && insertPlace(field.current, href, compose.setText)
  const bar = linkClip ? (
    <>
      {replying && <ReplyBar list={list} />}
      <LinkClipBar clip={linkClip} insert={insertLink} forwardHere={forwardTo !== null} />
    </>
  ) : replying ? (
    <ReplyBar list={list} />
  ) : forwarding ? (
    <ForwardBar
      key={key}
      submitRef={forwardButton}
      destinationLabel={titleOf(to, say)}
      list={list}
      remaining={slowLeft}
      insert={insertLink}
      sent={() => compose.forwarded(titleOf(to, say))}
    />
  ) : null

  const send = () => compose.send(() => setExpiryOpen(true))
  const tipHere =
    tip && tip.key === key && tip.text === text && tip.session === session && !shut && !stuck
  const dock = (
    <Dock gap="2xs">
      {tipHere && (
        <Surface tone="low" pad="md" radius="lg" gap="sm">
          <p role="status" className="text-sm">
            That&apos;s a command. Run it from the palette?
          </p>
          <Row gap="sm" wrap>
            <Button
              onClick={() => {
                setTip(null)
                openPalette(tip.query, account)
              }}
            >
              Open palette
            </Button>
            <Button
              onClick={() => {
                if (session.aborted) return
                setTip(null)
                sendSlashesAsText(account)
                send()
              }}
            >
              Send as text
            </Button>
          </Row>
        </Surface>
      )}
      <PeerCodeButton text={text} peer={peer} />
      {pollOpen && <CreatePollDialog target={pollOpen} onClose={() => setPollOpen(null)} />}
      {picking && (
        <SendLaterDialog
          side={later.side}
          onClose={() => setLaterOpen(null)}
          onPick={async at => {
            const e = await laterOpen.save(at)
            if (!e) setLaterOpen(open => (open === laterOpen ? null : open))
            return e
          }}
        />
      )}
      {expiryOpen && (
        <ExpiryDialog
          onPick={(seconds, relay) => {
            setExpiryOpen(false)
            compose.sendKept(seconds, relay)
          }}
          onClose={() => setExpiryOpen(false)}
        />
      )}
      <MessageTimerNote timer={to.timer} threadEnds={to.threadEnds} />
      <ComposerFiles compose={compose} />
      {later.notice !== null && (
        <OwnLoadNotice
          what={later.notice}
          lead="Could not load the messages scheduled here."
          retry={compose.fetchLater}
        />
      )}
      <ScheduledChip place={key} items={later.items} ops={later.ops} />
      {filtered && <SiteFilterNote />}
      <ComposerField
        inputRef={field}
        compose={compose}
        listKey={listKey}
        placeholder={
          hidden ? placeholderOf(to, say) : labelWith`${placeholderOf(to, say)}${suffix}`
        }
        slowLeft={slowLeft}
        blocked={stuck}
        bar={bar}
        forwardButton={forwarding && !replying && forwardTo ? forwardButton : undefined}
        inputProps={{ 'data-composer': peer ? 'p2p' : 'hosted' }}
        later={draft}
        onSend={() => {
          const query = slashTip(account, text)
          if (query) setTip({ key, text, query, session })
          else send()
        }}
        onPaste={e => compose.paste(pastedFiles(e))}
        embedsAsked={list === 'main'}
        tools={extra => (
          <>
            <AttachButton
              compose={compose}
              tools={{ ...extra, poll: poll ? () => setPollOpen(poll) : undefined }}
            />
            {list === 'main' && <DmLock place={place} />}
            {list === 'main' && <DmTimerButton place={place} />}
            {poll && (
              <IconButton
                icon={ChartColumn}
                label="Create poll"
                data-create-poll
                onClick={() => setPollOpen(poll)}
              />
            )}
          </>
        )}
      />
    </Dock>
  )
  return SNIPPETS_ENABLED ? (
    <SnippetScope compose={compose} input={field}>
      {dock}
    </SnippetScope>
  ) : (
    dock
  )
}

'use client'

import { ProfileWall } from '../fx/profile_wall'
import { AutomationConsentDialog, AutomationDeviceDialog } from './automation_device'
import { PersonalNote } from '../personal_note'
import { PictureMenu } from '../picture_menu'
import { Covered } from '../covered'
import { Name, NameInput, useNameLabel } from '../name'
import {
  p2pKey,
  p2pName,
  notAName,
  labelList,
  labelWith,
  unnamed,
  type Label,
} from '../../lib/names'
import { identityPerson } from '../../lib/people'
import { ActorLabel, PeerActorTag, usePeerActor } from '../view_actor'
import { IdentityEnrollment } from './identity_enrollment'
import { withP2pIdentity } from '../../lib/client/p2p_react'

import { useP2pApp, useP2p } from '../../lib/client/p2p_react'
import type { P2pApp } from '../../lib/p2p/app/runtime'

import { client } from '../../lib/client/client'
import { useAccount } from '../../lib/client/react'

import { useState } from 'react'
import {
  ArrowLeft,
  Ban,
  Check,
  Mail,
  Menu,
  Fingerprint,
  QrCode as QrIcon,
  UserPlus,
  Waypoints,
  X,
} from 'lucide-react'
import { useStore, type RChatState } from '../../lib/store'

import { p2pTileCount } from '../../lib/p2p/alerts'
import { dmRoomId, movedText, MOVING_TEXT, RESUME_TEXT } from '../../lib/p2p/dm'
import {
  displayName,
  requests as requestsOf,
  shieldOf,
  visibleContacts,
  type Contact,
} from '../../lib/p2p/contacts'
import { fingerprint } from '../../lib/p2p/keys'
import { ADDRESS_HIDDEN, UNREACHABLE_TEXT, webRtcHelp } from '../../lib/p2p/node'
import { webRtcHost } from '../../lib/platform/desktop'
import { NOT_STARTED, startFailure, statusText } from '../../lib/p2p/home_card'
import { addsContacts } from '../../lib/p2p/conversations'
import { enterKey } from '../../lib/keys'
import { longPress } from '../context_menu'
import { RailPingBadge } from '../ping_badge'
import { P2pDmPane } from './p2p_dm_pane'
import P2pLetters from './p2p_letters'
import { PeerContactDialog, PeerPostButtons } from '../profile_posts/peer'
import { VoiceDock } from '../voice_grid'
import { Dialog, fieldCls, Masked, TopDialog, DialogActions } from '../ui'
import { AddContactDialog } from './add_contact'
import { PeerConversationList } from './conversation_list'
import { RequestLine } from './request_line'
import { VerifyDialog } from './verify_dialog'
import { P2pFolderDialog, ServerInviteDialog, ServerNewDialog } from './p2p_invite_dialog'
import { ProfileResetDialog, ServerProfileDialog } from './p2p_server_profile'
import { P2pAdminDialog } from './p2p_admin'
import { LeaderboardDialog } from '../leaderboard'
import { ServerSettingsDialog } from './p2p_server_settings'
import { PermsDialog } from './p2p_server_roles'
import { ChannelFeaturesDialog } from '../features_section'
import { P2pRoom } from '../../lib/place/place'
import { P2pSeparatorDialog } from './p2p_separator_dialog'
import { ServerInviteRows } from './p2p_server_view'
import { CoOwnerAsks, LostDeviceDialog, RecoverDialog, TransferAsks } from './p2p_server_flows'
import {
  AccountChip,
  badgeDate,
  ContactShield,
  KeyAvatar,
  P2pBadge,
  PresenceDot,
  presenceText,
  shieldText,
} from './p2p_badge'
import { badgeState } from '../../lib/p2p/badge'
import { ctxFor } from '../../lib/actions/ctx'
import { actionPress, menuItems, openActionMenu } from '../../lib/actions/menu'
import { LabelText, useInstanceLabel } from '../instance_badge'
import { ConversationRow } from '../conversation_row'
import { P2pDm } from '../../lib/place/place'
import { noticeOf } from '../../lib/place/conversation'
import { DmListSkeleton } from '../skeletons'
import { ActionGrid, NavigationList, Row, Stack, Surface, Inset } from '../layout'
import { ClosedComposer } from '../composer_frame'
import { time } from '../../lib/platform/time'
import { Button, IconButton, LinkButton, Tile, CardButton } from '../controls'

// When the conversation with a contact last had a message (0 without one).
export const lastTsOf =
  (rooms: Record<string, { lastTs: number }>, me: string | null) => (ik: string) =>
    me ? (rooms[dmRoomId(me, ik)]?.lastTs ?? 0) : 0

const count = (n: number, one: string, many: string) =>
  n ? [notAName(`${n} ${n === 1 ? one : many}`)] : []

// The P2P tile in the rail's P2P frame: opens the contacts. What waits for an answer (message
// requests, server invites, co-owner and transfer asks) shows as its badge; conversation pings
// count on the DM tile.
function P2pRailTileBody({ actorLabel }: { actorLabel?: Label }) {
  const identity = useP2pApp()!
  const { p2p } = identity

  const acct = useAccount()

  const open = useP2p(s => s.home && !s.dmList)
  const enabled = useP2p(s => s.enabled)
  const pending = useP2p(s => requestsOf(s.contacts).length)
  const invites = useP2p(s => s.serverInvites.length)
  const asks = useP2p(s => s.coOwnerAsks.length + s.transferAsks.length)
  const badge = useP2p(p2pTileCount)
  const label = labelList([
    actorLabel ?? unnamed('Peer-to-peer'),
    ...count(pending, 'message request', 'message requests'),
    ...count(invites, 'server invite', 'server invites'),
    ...count(asks, 'request to answer', 'requests to answer'),
  ])
  return (
    <Tile
      data-p2p-tile
      data-peer-home
      onClick={() => {
        const alreadyShown = client.shown() === acct && acct.identities.viewed() === identity
        if (!alreadyShown && actorLabel) {
          client.show(acct)
          acct.identities.show(identity)
        }
        if (open && (alreadyShown || !actorLabel)) p2p.closeHome()
        else p2p.openHome()
      }}
      {...(enabled
        ? longPress((x, y) => openActionMenu(x, y, { kind: 'p2p_home' }, undefined, acct, identity))
        : {})}
      tone={open ? 'p2p-active' : 'p2p'}
      label={actorLabel ?? 'Peer-to-peer'}
      tooltip={label}
      pressed={open}
    >
      {actorLabel ? (
        <span className="inline-flex shrink-0 rounded-full outline-2 outline-dashed outline-tertiary">
          <KeyAvatar
            person={identityPerson(identity.useP2p.getState().ik ?? identity.localId, 'own')}
            size={28}
            covered
          />
        </span>
      ) : (
        <Waypoints size={22} />
      )}
      {badge > 0 && <RailPingBadge count={badge} />}
    </Tile>
  )
}

const ENABLE_COPY =
  'Stored only on your devices. Delivered only when the other side is online. The instance can see when you connect, not what you send. Not filtered or moderated by the instance.'

// Another tab runs P2P for this account; only one tab may at a time.
function ElsewhereNoticeBody() {
  const identity = useP2pApp()!
  const { p2p } = identity

  return (
    <Surface role="status" pad="md" tone="plain" radius="none">
      <Row gap="md" wrap>
        <p className="text-sm">P2P is open in another tab.</p>
        <Button data-p2p-use-here onClick={() => p2p.useHere()}>
          Use here
        </Button>
      </Row>
    </Surface>
  )
}

export const ALERT_TEXT =
  'Your P2P identity may be used on another device. Reset your identity to lock it out.'
export const RESET_BODY =
  'You get a new key. Contacts move over when you next connect, but have to verify you again.'
const RESET_MOVED_BODY =
  'You get a new key. This browser no longer has the old one, so contacts get a request from the new key and have to accept and verify you again.'

export const confirmResetFor = (identity: P2pApp) => (ask: RChatState['askConfirm']) => {
  const { p2p } = identity
  return ask({
    title: 'Reset your P2P identity?',
    body: identity.useP2p.getState().movedAt === null ? RESET_BODY : RESET_MOVED_BODY,
    confirm: 'Reset',
    action: () => void p2p.resetIdentity(),
  })
}

// Contacts showed us signs of another copy of this identity, or it moved without an export here.
function IdentityAlertBody() {
  const identity = useP2pApp()!
  const { p2p } = identity

  const alertAt = useP2p(s => s.alertAt)
  const ask = useStore(s => s.askConfirm)
  if (alertAt === null) return null
  return (
    <Surface role="alert" data-p2p-alert pad="lg" gap="md" tone="error" align="start">
      <p className="text-sm">{ALERT_TEXT}</p>
      <Row gap="sm" align="stretch" wrap>
        <Button variant="danger" onClick={() => confirmResetFor(identity)(ask)}>
          Reset identity
        </Button>
        <Button onClick={() => void p2p.clearAlert()}>Dismiss</Button>
      </Row>
    </Surface>
  )
}

// A P2P export was made here: sending waits, so nothing written here misses the new device.
// `bar`: in the composer's place.
function MovingBannerBody({ bar = false }: { bar?: boolean }) {
  const identity = useP2pApp()!
  const { p2p } = identity

  const movingAt = useP2p(s => s.movingAt)
  const moved = useP2p(s => s.status === 'moved')
  const ask = useStore(s => s.askConfirm)
  if (movingAt === null || moved) return null
  const body = (
    <>
      <p className="text-sm text-on-surface">{MOVING_TEXT}</p>
      <Button
        onClick={() =>
          ask({
            title: 'Resume sending here?',
            body: RESUME_TEXT,
            confirm: 'Resume',
            action: () => void p2p.resumeSending(),
          })
        }
      >
        Resume
      </Button>
    </>
  )
  if (bar)
    return (
      <ClosedComposer role="status" data-p2p-moving>
        {body}
      </ClosedComposer>
    )
  return (
    <Surface role="status" data-p2p-moving pad="lg" gap="md" align="start">
      {body}
    </Surface>
  )
}

// The PeerJS server didn't answer: the node keeps trying, and Retry tries now.
function UnreachableNoticeBody() {
  const identity = useP2pApp()!
  const { p2p } = identity

  return (
    <Surface role="status" data-p2p-unreachable pad="lg" gap="md" align="start">
      <p className="text-sm text-on-surface">{UNREACHABLE_TEXT}</p>
      <Button onClick={() => void p2p.retry()}>Retry</Button>
    </Surface>
  )
}

// PeerJS found no WebRTC here: no retry helps, so there is no Retry.
export function UnsupportedNotice() {
  return (
    <Surface role="status" data-p2p-unsupported pad="lg">
      <p className="text-sm break-words text-on-surface">{webRtcHelp(webRtcHost())}</p>
    </Surface>
  )
}

function AddressNoticeBody() {
  const identity = useP2pApp()!
  const { p2p } = identity

  return (
    <Surface role="status" data-p2p-address-hidden pad="lg" gap="md" align="start">
      <p className="text-sm text-on-surface">{ADDRESS_HIDDEN}</p>
      <Button onClick={p2p.dismissAddress}>Dismiss</Button>
    </Surface>
  )
}

// This browser's identity moved to another device: it can only read, or remove its copy.
function MovedBannerBody() {
  const identity = useP2pApp()!
  const { p2p } = identity

  const movedAt = useP2p(s => s.movedAt)
  const ask = useStore(s => s.askConfirm)
  return (
    <Surface role="status" data-p2p-moved pad="lg" gap="md" align="start">
      <p className="text-sm text-on-surface">{movedText(movedAt)}</p>
      <Button
        variant="danger"
        onClick={() =>
          ask({
            title: 'Remove P2P data from this browser?',
            body: 'The identity lives on the other device now. Contacts and history are deleted from this browser.',
            confirm: 'Remove',
            action: () => void p2p.removeData(),
          })
        }
      >
        Remove P2P data from this browser
      </Button>
    </Surface>
  )
}

function EnableDialogBody() {
  const identity = useP2pApp()!
  const { p2p } = identity

  const account = useAccount()
  return (
    <TopDialog label="Add a P2P identity" wide backdrop onCancel={p2p.closeDialog}>
      <IdentityEnrollment account={account} cancel={p2p.closeDialog} pad="none" />
    </TopDialog>
  )
}

function DroppedNote({ n }: { n: number }) {
  const identity = useP2pApp()!
  const { p2p } = identity

  return (
    <Surface pad="md" inset="bar" tone="plain" radius="none">
      <Row as="p" gap="sm">
        <span className="text-xs text-on-surface-variant">
          {n === 1 ? '1 request was' : `${n} requests were`} dropped to limit spam.
        </span>
        <span className="text-xs">
          <LinkButton onClick={() => void p2p.clearDropped()} tone="muted" underlined>
            Dismiss
          </LinkButton>
        </span>
      </Row>
    </Surface>
  )
}

function ContactNotice({ c, words }: { c: Contact; words: string }) {
  return (
    <>
      <Name of={p2pName(displayName(c))} /> {words}
    </>
  )
}

// A contact: opens the conversation (in the P2P home, or beside the instance's DM list with
// `where="dms"`), or the contact's card while it isn't mutual.
function ContactRowBody({
  c,
  active = false,
  where = 'home',
}: {
  c: Contact
  presence?: unknown
  active?: boolean
  where?: 'home' | 'dms'
}) {
  const identity = useP2pApp()!
  const me = useP2p(s => s.me)
  if (!me) return null
  return (
    <ConversationRow
      place={P2pDm.open(identity, dmRoomId(me, c.ik))}
      look="card"
      active={active}
      where={where}
    />
  )
}

function RequestRow({ c }: { c: Contact }) {
  const identity = useP2pApp()!
  const { p2p } = identity
  const acct = useAccount()
  const me = useP2p(s => s.me)
  const called = useNameLabel(p2pName(displayName(c)), 'this person')
  const target = { kind: 'p2p_contact', c, me } as const
  const shield = shieldOf(c)
  return (
    <Surface
      as="li"
      data-request={c.ik}
      pad="md"
      gap="2xs"
      tone="base"
      radius="lg"
      {...longPress((x, y) => openActionMenu(x, y, target, undefined, acct, identity))}
    >
      <RequestLine
        leading={<KeyAvatar person={identityPerson(c.ik, 'request')} />}
        actions={
          <>
            <IconButton
              icon={Check}
              label={labelWith`Accept ${called}`}
              tooltip="Accept"
              tone="primary"
              size="lg"
              onClick={() => void p2p.accept(c.ik)}
            />
            <IconButton
              icon={X}
              label={labelWith`Deny ${called}`}
              tooltip="Deny"
              tone="error"
              size="lg"
              onClick={() => void p2p.ignore(c.ik)}
            />
            <IconButton
              icon={Ban}
              label={labelWith`Block ${called}`}
              tooltip="Block"
              tone="danger"
              size="lg"
              onClick={e =>
                actionPress('member_block', target, acct, identity)?.(e.clientX, e.clientY)
              }
            />
          </>
        }
      >
        <Row as="p" gap="xs" lineGap="3xs" wrap>
          <Row as="span" gap="xs">
            <Name of={p2pName(displayName(c))} look="truncate text-sm font-medium" />
            <ContactShield kind={shield} size={14} />
          </Row>
          <AccountChip ik={c.ik} />
        </Row>
        <Name
          as="p"
          of={p2pKey(fingerprint(c.ik))}
          look="truncate font-mono text-2xs text-on-surface-variant"
        />
      </RequestLine>
      {shield === 'warning' && (
        <p className="text-xs text-error">Uses the same name or account as one of your contacts.</p>
      )}
      {c.intros.map((t, i) => (
        <Covered what="about" as="p" key={i} look="text-sm break-words whitespace-pre-wrap">
          <Masked text={t} />
        </Covered>
      ))}
    </Surface>
  )
}

function Off() {
  const identity = useP2pApp()!
  const { p2p } = identity

  const error = useP2p(s => s.error)
  return (
    <Inset
      pad="lg"
      gap="lg"
      align="center"
      justify="center"
      place="mx-auto max-w-md"
      look="min-h-full text-center wrap-anywhere"
    >
      <Waypoints size={40} className="text-tertiary" />
      <h2 className="text-xl font-medium">Peer-to-peer contacts</h2>
      <p className="text-sm text-on-surface-variant">{ENABLE_COPY}</p>
      {error && (
        <p role="alert" className="text-sm text-error">
          <LabelText text={error} />
        </p>
      )}
      <Button variant="filled" size="md" onClick={() => p2p.openDialog({ kind: 'enable' })}>
        Turn on P2P
      </Button>
    </Inset>
  )
}

// Conversations on the left (desktop), the open one on the right.
function DmList() {
  const identity = useP2pApp()!
  const { p2pDm } = identity

  const open = useP2p(s => s.chat?.peer ?? null)
  return (
    <aside className="hidden w-72 max-w-1/2 shrink-0 flex-col border-r border-outline-variant bg-surface-container-low md:flex">
      <Inset
        as="header"
        pad="md"
        inset="sides"
        gap="sm"
        row
        border="bottom"
        look="min-h-12"
        place="shrink-0"
      >
        <LinkButton onClick={p2pDm.closeDm} tone="inherit">
          Contacts
        </LinkButton>
        <P2pBadge />
      </Inset>
      <PeerConversationList where="home" open={open} />
      <VoiceDock />
    </aside>
  )
}

function P2pHomeBody({ onMenu }: { onMenu: () => void }) {
  const identity = useP2pApp()!
  const { p2pDm } = identity

  const chatOpen = useP2p(s => s.chat !== null)
  if (chatOpen)
    return (
      <div className="flex min-w-0 flex-1">
        <DmList />
        <P2pDmPane onBack={p2pDm.closeDm} onMenu={onMenu} />
      </div>
    )
  return <P2pContacts onMenu={onMenu} />
}

function P2pContacts({ onMenu }: { onMenu: () => void }) {
  const actor = usePeerActor()
  const identity = useP2pApp()!
  const { p2p } = identity

  const { label } = useInstanceLabel()
  const enabled = useP2p(s => s.enabled)
  const loading = useP2p(s => s.loading)
  const status = useP2p(s => s.status)
  const paused = useP2p(s => s.paused)
  const contacts = useP2p(s => s.contacts)
  const presence = useP2p(s => s.presence)
  const elsewhere = useP2p(s => s.elsewhere)
  const reader = useP2p(s => s.reader)
  const dropped = useP2p(s => s.dropped)
  const addressHidden = useP2p(s => s.addressHidden)
  const failure = useP2p(s => startFailure(s))
  const [showBlocked, setShowBlocked] = useState(false)
  const [letters, setLetters] = useState(false)
  const list = visibleContacts(contacts)
  const pending = requestsOf(contacts)
  const blockedList = contacts.filter(c => c.state === 'blocked')
  const adds = addsContacts({ enabled, loading, elsewhere })

  if (enabled && letters)
    return (
      <main className="flex min-w-0 flex-1 flex-col bg-surface">
        <Inset as="header" row pad="md" inset="sides" gap="xs" border="bottom">
          <Button icon={ArrowLeft} onClick={() => setLetters(false)}>
            Contacts
          </Button>
          <ActorLabel actor={actor} header />
        </Inset>
        <Stack gap="none" place="mx-auto min-h-0 w-full max-w-2xl flex-1">
          <P2pLetters />
        </Stack>
      </main>
    )

  return (
    <main className="flex min-w-0 flex-1 flex-col bg-surface">
      <Inset
        as="header"
        pad="sm"
        inset="sides"
        justify="center"
        border="bottom"
        look="@container min-h-12"
        place="shrink-0"
      >
        <Row gap="xs" lineGap="3xs" wrap>
          <Row gap="xs" place="grow basis-48">
            <IconButton
              icon={Menu}
              label="Menu"
              onClick={onMenu}
              size="lg"
              tone="inherit"
              place="md:hidden"
            />
            <ActorLabel actor={actor} header />
            <Stack gap="none" rowFrom="md" rowGap="sm" place="grow basis-32">
              <Row gap="xs" lineGap="3xs" wrap>
                <span className="font-medium">Contacts</span>
                <P2pBadge />
              </Row>
              {enabled && !elsewhere && (
                <span
                  data-p2p-status={status}
                  className="min-w-0 truncate text-xs text-on-surface-variant"
                >
                  {loading ? (
                    'Starting…'
                  ) : (
                    <LabelText
                      text={failure === null ? statusText(status, paused, label) : NOT_STARTED}
                    />
                  )}
                </span>
              )}
            </Stack>
          </Row>
          {enabled && (
            <Row gap="2xs" place="ml-auto">
              <Button title="Add a P2P identity" onClick={() => p2p.openDialog({ kind: 'enable' })}>
                <Fingerprint size={20} className="shrink-0 @md:hidden" aria-hidden />
                <span className="@max-md:sr-only">Add a P2P identity</span>
              </Button>
              {adds && (
                <>
                  <IconButton
                    icon={QrIcon}
                    label="Show my code"
                    size="lg"
                    onClick={() => p2p.openDialog({ kind: 'add', tab: 'mine' })}
                  />
                  <IconButton
                    icon={UserPlus}
                    label="Add contact"
                    size="lg"
                    onClick={() => p2p.openDialog({ kind: 'add' })}
                  />
                </>
              )}
            </Row>
          )}
        </Row>
      </Inset>
      <div className="min-h-0 flex-1 overflow-y-auto">
        {!enabled ? (
          <Off />
        ) : elsewhere && !reader ? (
          <Surface pad="lg" tone="plain" radius="none" place="mx-auto max-w-2xl">
            <ElsewhereNotice />
          </Surface>
        ) : (
          <Surface pad="lg" gap="xl" tone="plain" radius="none" place="mx-auto max-w-2xl">
            {elsewhere && <ElsewhereNotice />}
            {!elsewhere && <IdentityAlert />}
            {status === 'moved' && !elsewhere && <MovedBanner />}
            {status === 'unreachable' && !elsewhere && <UnreachableNotice />}
            {status === 'unsupported' && !elsewhere && <UnsupportedNotice />}
            {failure !== null && (
              <Surface as="p" role="alert" data-p2p-not-started pad="lg" tone="error">
                <span className="text-sm break-words">
                  <LabelText text={failure} />
                </span>
              </Surface>
            )}
            {addressHidden && status === 'online' && !elsewhere && <AddressNotice />}
            {!elsewhere && <MovingBanner />}
            <Row gap="sm" wrap>
              <Button variant="tonal" icon={Mail} onClick={() => setLetters(true)}>
                P2P letters
              </Button>
              <PeerPostButtons />
            </Row>
            {dropped > 0 && <DroppedNote n={dropped} />}
            <CoOwnerAsks />
            <TransferAsks />
            <ServerInviteRows />
            {pending.length > 0 && (
              <Stack as="section" aria-label="Message requests" gap="none">
                <Surface pad="md" inset="bar" tone="plain" radius="none">
                  <p className="text-xs font-medium tracking-wide text-on-surface-variant uppercase">
                    Message requests ({pending.length})
                  </p>
                </Surface>
                <Stack as="ul" gap="sm">
                  {pending.map(c => (
                    <RequestRow key={c.ik} c={c} />
                  ))}
                </Stack>
              </Stack>
            )}
            {list.length === 0 && pending.length === 0 && loading ? (
              <DmListSkeleton seed={identity.localId} label="Loading contacts" />
            ) : list.length === 0 && pending.length === 0 ? (
              <Surface pad="xl" gap="md" tone="plain" radius="none" align="start">
                <p className="font-medium">No P2P contacts yet</p>
                <p className="text-sm text-on-surface-variant">
                  Swap contact codes with someone: scan theirs, paste it, or show them yours.
                </p>
                {adds && (
                  <ActionGrid label="Contact codes">
                    <Button
                      variant="tonal"
                      size="md"
                      onClick={() => p2p.openDialog({ kind: 'add' })}
                    >
                      Add contact
                    </Button>
                    <Button
                      variant="tonal"
                      size="md"
                      onClick={() => p2p.openDialog({ kind: 'add', tab: 'mine' })}
                    >
                      Show my code
                    </Button>
                  </ActionGrid>
                )}
              </Surface>
            ) : (
              list.length > 0 && (
                <Stack as="section" aria-label="Contacts" gap="none">
                  <Surface pad="md" inset="bar" tone="plain" radius="none">
                    <p className="text-xs font-medium tracking-wide text-on-surface-variant uppercase">
                      Contacts ({list.length})
                    </p>
                  </Surface>
                  <NavigationList as="ul">
                    {list.map(c => (
                      <ContactRow key={c.ik} c={c} presence={presence[c.ik] ?? 'offline'} />
                    ))}
                  </NavigationList>
                </Stack>
              )
            )}
            {blockedList.length > 0 && (
              <Stack as="section" gap="sm" align="start">
                <Button onClick={() => setShowBlocked(v => !v)}>
                  {showBlocked ? 'Hide blocked' : `Blocked (${blockedList.length})`}
                </Button>
                {showBlocked && (
                  <NavigationList as="ul" place="w-full">
                    {blockedList.map(c => (
                      <ContactRow key={c.ik} c={c} presence="offline" />
                    ))}
                  </NavigationList>
                )}
              </Stack>
            )}
          </Surface>
        )}
      </div>
    </main>
  )
}

function ContactDialog({ ik }: { ik: string }) {
  const identity = useP2pApp()!
  const { p2p } = identity

  const acct = useAccount()

  const c = useP2p(s => s.contacts.find(x => x.ik === ik))
  const presence = useP2p(s => s.presence[ik] ?? 'offline')
  if (!c) return null
  const shield = shieldOf(c)
  const notice = noticeOf(c)
  return (
    <PeerContactDialog ik={ik}>
      <PeerActorTag seen />
      <Stack gap="lg">
        <Row gap="md">
          <span className="relative">
            <PictureMenu subject={{ kind: 'peer', ik }} available={c.state !== 'blocked'}>
              <KeyAvatar person={identityPerson(c.ik, 'contact')} size={48} animate />
            </PictureMenu>
            <PresenceDot presence={presence} />
          </span>
          <div className="min-w-0">
            <Name as="p" of={p2pName(displayName(c))} look="truncate text-lg font-medium" />
            {c.petname && c.name && (
              <Name
                as="p"
                of={p2pName(c.name)}
                before="Calls themselves "
                look="truncate text-xs text-on-surface-variant"
              />
            )}
            <p className="text-xs text-on-surface-variant">
              {c.state === 'outgoing'
                ? 'Request sent. They see it the next time you are both online.'
                : c.state === 'blocked'
                  ? 'Blocked'
                  : presenceText(presence)}
            </p>
          </div>
        </Row>
        <CardButton onClick={() => p2p.openDialog({ kind: 'verify', ik })} tone="base" pad="md">
          <ContactShield kind={shield} />
          <span className="flex-1">
            {shieldText(shield)}
            {c.verifiedAt && shield === 'verified' && (
              <span className="text-on-surface-variant">
                {' '}
                on {new Date(c.verifiedAt).toLocaleDateString()}
              </span>
            )}
          </span>
          <span className="text-primary">Verify</span>
        </CardButton>
        <PersonalNote person={ik} peer />
        <BadgeRow ik={c.ik} />
        {notice && (
          <p className="text-sm text-on-surface-variant">
            <ContactNotice c={c} words={notice} />
          </p>
        )}
        <Name
          as="p"
          of={p2pKey(fingerprint(c.ik))}
          look="font-mono text-xs text-on-surface-variant"
        />
        <Row gap="sm" justify="end" wrap>
          {menuItems(
            ctxFor(
              acct.store.getState(),
              { kind: 'p2p_contact', c, me: identity.useP2p.getState().me },
              'menu',
              acct,
              identity
            )
          )
            .filter(item => item.action && !item.submenu)
            .map(item => (
              <Button
                variant={item.danger ? 'danger' : 'text'}
                key={item.label}
                onClick={item.action}
              >
                {item.label}
              </Button>
            ))}
        </Row>
        <ProfileWall contact={c.state === 'mutual'} />
      </Stack>
    </PeerContactDialog>
  )
}

// The account badge on the contact's card: the chip, when it was checked, and what it means.
function BadgeRow({ ik }: { ik: string }) {
  const slot = useP2p(s => s.badges[ik])
  const state = badgeState(slot, time().now())
  if (!slot || !state) return null
  const ok = slot.ok
  return (
    <Surface data-badge-row pad="md" gap="2xs" tone="base" radius="lg">
      <span className="flex min-w-0">
        <AccountChip ik={ik} pressable />
      </span>
      <p className="text-xs text-on-surface-variant">
        {state === 'confirmed' && ok
          ? `The instance says this P2P identity belongs to that account. Checked ${badgeDate(ok.checked)}.`
          : state === 'expired' && ok
            ? `It expired on ${badgeDate(ok.exp * 1000)}. They may have turned their badge off.`
            : "The instance couldn't be asked about it yet. Trying again later."}
      </p>
    </Surface>
  )
}

function RenameDialog({ ik }: { ik: string }) {
  const identity = useP2pApp()!
  const { p2p } = identity

  const c = useP2p(s => s.contacts.find(x => x.ik === ik))
  const [name, setName] = useState(c?.petname ?? '')
  if (!c) return null
  const save = () => {
    void p2p.rename(ik, name)
    p2p.closeDialog()
  }
  return (
    <Dialog title="Rename contact" onClose={p2p.closeDialog} compact>
      <Stack gap="xl">
        <Stack gap="xs">
          <NameInput
            autoFocus
            value={name}
            maxLength={p2p.limits().contacts.petnameMax}
            onChange={e => setName(e.target.value)}
            onKeyDown={e => {
              if (enterKey(e)) save()
            }}
            placeholder={c.name || 'Name'}
            aria-label="Name for this contact"
            className={`${fieldCls} w-full`}
          />
          <p className="text-xs text-on-surface-variant">
            Only you see this name. Leave empty to use theirs.
          </p>
        </Stack>
        <DialogActions size="md" onCancel={p2p.closeDialog}>
          <Button variant="filled" size="md" onClick={save}>
            Save
          </Button>
        </DialogActions>
      </Stack>
    </Dialog>
  )
}

function P2pDialogsBody() {
  const identity = useP2pApp()!
  const dialog = useP2p(s => s.dialog)
  const me = useStore(s => s.me !== null)
  if (!dialog || !me) return null
  switch (dialog.kind) {
    case 'add':
      return <AddContactDialog initial={dialog.tab} />
    case 'verify':
      return <VerifyDialog ik={dialog.ik} tab={dialog.tab} />
    case 'contact':
      return <ContactDialog key={dialog.ik} ik={dialog.ik} />
    case 'rename':
      return <RenameDialog key={dialog.ik} ik={dialog.ik} />
    case 'enable':
      return <EnableDialog />
    case 'server_new':
      return <ServerNewDialog tab={dialog.tab} code={dialog.code} />
    case 'server_invite':
      return <ServerInviteDialog key={dialog.room} room={dialog.room} ch={dialog.ch ?? null} />
    case 'leaderboard':
      return <LeaderboardDialog key={dialog.room} place={P2pRoom.open(identity, dialog.room)} />
    case 'server_settings':
      return <ServerSettingsDialog key={dialog.room} room={dialog.room} tab={dialog.tab} />
    case 'server_profile':
      return <ServerProfileDialog key={dialog.room} room={dialog.room} />
    case 'automation_device':
      return <AutomationDeviceDialog key={dialog.room} room={dialog.room} />
    case 'automation_consent':
      return (
        <AutomationConsentDialog
          key={`${dialog.room}\n${dialog.authors.join(',')}`}
          room={dialog.room}
          authors={dialog.authors}
        />
      )
    case 'profile_reset':
      return (
        <ProfileResetDialog
          key={`${dialog.room}\n${dialog.ik}`}
          room={dialog.room}
          ik={dialog.ik}
        />
      )
    case 'admin':
      return (
        <P2pAdminDialog key={`${dialog.room}\n${dialog.ik}`} room={dialog.room} ik={dialog.ik} />
      )
    case 'channel_features':
      return (
        <ChannelFeaturesDialog
          place={P2pRoom.open(identity, dialog.room)}
          channel={dialog.ch}
          onClose={
            dialog.fromSettings
              ? () =>
                  identity.p2p.openDialog({
                    kind: 'server_settings',
                    room: dialog.room,
                    tab: 'channels',
                  })
              : identity.p2p.closeDialog
          }
        />
      )
    case 'perms':
      return (
        <PermsDialog
          key={`${dialog.room}:${dialog.ch ?? dialog.cat}`}
          room={dialog.room}
          ch={dialog.ch}
          cat={dialog.cat}
        />
      )
    case 'separator':
      return (
        <P2pSeparatorDialog
          key={`${dialog.room}:${dialog.id ?? 'new'}`}
          room={dialog.room}
          id={dialog.id}
          cat={dialog.cat}
        />
      )
    case 'p2p_folder':
      return (
        <P2pFolderDialog key={dialog.id} id={dialog.id} colorFirst={dialog.focus === 'color'} />
      )
    case 'lost_device':
      return <LostDeviceDialog key={dialog.dk} dk={dialog.dk} />
    case 'recover':
      return <RecoverDialog />
  }
}

export const P2pRailTile = withP2pIdentity(P2pRailTileBody)
export const ElsewhereNotice = withP2pIdentity(ElsewhereNoticeBody)
export const IdentityAlert = withP2pIdentity(IdentityAlertBody)
export const MovingBanner = withP2pIdentity(MovingBannerBody)
export const UnreachableNotice = withP2pIdentity(UnreachableNoticeBody)
export const AddressNotice = withP2pIdentity(AddressNoticeBody)
export const MovedBanner = withP2pIdentity(MovedBannerBody)
export const EnableDialog = withP2pIdentity(EnableDialogBody)
export const ContactRow = withP2pIdentity(ContactRowBody)
export const P2pHome = withP2pIdentity(P2pHomeBody)
export const P2pDialogs = withP2pIdentity(P2pDialogsBody)

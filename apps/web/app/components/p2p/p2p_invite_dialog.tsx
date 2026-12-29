'use client'

import { rememberAnswers, type RoomDraft } from '../../lib/widget_join'
import { codeAreaCls } from '../code_box'
import { Name, NameArea, NameInput } from '../name'
import { p2pName, roomName } from '../../lib/names'
import { identityPerson } from '../../lib/people'
import { Button, Tab } from '../controls'
import { FirstLine, Grid, Row, Stack, Surface } from '../layout'
import { client } from '../../lib/client/client'
import { useAccount } from '../../lib/client/react'
import { withP2pIdentity } from '../../lib/client/p2p_react'

import { useP2pApp, useP2p } from '../../lib/client/p2p_react'

import { useMemo, useState } from 'react'
import { Waypoints } from 'lucide-react'
import { NEEDS_INVITER } from '../../lib/p2p/app'
import { LINK_PREFIX } from '../../lib/p2p/server/types'
import { displayName } from '../../lib/p2p/contacts'
import { Dialog, DialogActions, FieldError, fieldCls } from '../ui'
import { EditFolderDialog } from '../folder_dialog'
import type { Folder } from '../../lib/nav_layout'
import { KeyAvatar, P2pBadge } from './p2p_badge'
import { InviteSection } from '../invite_dialog'
import { P2pRoom } from '../../lib/place/place'
import { QrScan } from './qr_scan'
import { RequestLine } from './request_line'
import { CoOwnerAsks, CoOwnerPicker } from './p2p_server_flows'
import { CODE_RETRY_TEXT, OWNER_TEXT } from '../../lib/p2p/flows'

const IP_NOTE =
  'Members you connect with can see your IP address unless you use relay only (Settings, Voice and P2P).'

// Invite codes of P2P servers: a code names the server, a secret and a few
// members who can let people in; it expires and can be revoked. Joining with one needs one of
// those members online.

function ServerInviteDialogBody({ room, ch = null }: { room: string; ch?: string | null }) {
  const identity = useP2pApp()!
  const { p2p, p2pServer } = identity

  const v = useP2p(s => s.servers[room])
  const contacts = useP2p(s => s.contacts)
  const [invited, setInvited] = useState<Set<string>>(new Set())
  const candidates = useMemo(
    () =>
      contacts.filter(
        c =>
          c.state === 'mutual' &&
          !v?.members.some(m => m.ik === c.ik && (m.m === 'join' || m.m === 'ban'))
      ),
    [contacts, v]
  )
  if (!v) return null
  return (
    <Dialog title="Invite people" onClose={p2p.closeDialog} full>
      <InviteSection
        place={P2pRoom.open(identity, room)}
        channel={ch}
        name={<Name of={roomName(v.name)} look="font-medium text-on-surface" />}
      >
        <Stack as="section" gap="sm">
          <p className="text-xs font-medium tracking-wide text-on-surface-variant uppercase">
            Invite a contact
          </p>
          {candidates.length === 0 ? (
            <p className="text-sm text-on-surface-variant">
              Your P2P contacts are all here already, or you have none yet.
            </p>
          ) : (
            <Stack as="ul" gap="2xs">
              {candidates.map(c => {
                const pending =
                  invited.has(c.ik) || v.members.some(m => m.ik === c.ik && m.m === 'invite')
                return (
                  <Surface as="li" key={c.ik} pad="sm" tone="plain" radius="lg">
                    <RequestLine
                      leading={<KeyAvatar person={identityPerson(c.ik, 'contact')} size={32} />}
                      actions={
                        <Button
                          disabled={pending}
                          onClick={() =>
                            void p2pServer.invite(room, c.ik).then(r => {
                              if (r !== null) setInvited(s => new Set(s).add(c.ik))
                            })
                          }
                        >
                          {pending ? 'Invited' : 'Invite'}
                        </Button>
                      }
                    >
                      <Name of={p2pName(displayName(c))} look="truncate text-sm" />
                    </RequestLine>
                  </Surface>
                )
              })}
            </Stack>
          )}
        </Stack>
      </InviteSection>
    </Dialog>
  )
}

type NewTab = 'create' | 'join'

function ServerNewDialogBody({
  tab: first = 'create',
  code: given = '',
  routed,
  draft,
}: {
  tab?: NewTab
  code?: string
  draft?: RoomDraft
  routed?: { close(): void; valid(): boolean; finish(): void }
}) {
  const ownerAccount = useAccount()

  const identity = useP2pApp()!
  const { p2pServer, p2p } = identity

  const [tab, setTab] = useState<NewTab>(given ? 'join' : first)
  const [name, setName] = useState('')
  const [coOwners, setCoOwners] = useState<string[]>([])
  const [code, setCode] = useState(given)
  const [password, setPassword] = useState('')
  const [scan, setScan] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const enabled = useP2p(s => s.enabled)
  const ready = useP2p(s => s.status === 'online' || s.status === 'connecting')
  const peek = code.trim() ? p2pServer.peek(code) : null
  const isLink = code.trim().startsWith(LINK_PREFIX)
  const create = async () => {
    setBusy(true)
    setError(null)
    const room = await p2pServer.create(name, coOwners)
    setBusy(false)
    if (!room) setError(ownerAccount.store.getState().toast?.text ?? "Couldn't create the server")
  }
  const join = async () => {
    if (routed && !routed.valid()) return routed.close()
    setBusy(true)
    setError(null)
    const shown = client.shown()
    const navigation = shown.store.navigationMark()
    const selection = client.actorSelectionMark()
    const dialog = identity.useP2p.getState().dialog
    const room = await p2pServer.join(code, isLink ? password || undefined : undefined)
    setBusy(false)
    if (
      !identity.isCurrent() ||
      client.shown() !== shown ||
      client.actorSelectionMark() !== selection ||
      shown.store.navigationMark() !== navigation ||
      (routed ? !routed.valid() : identity.useP2p.getState().dialog !== dialog)
    )
      return
    if (!room) setError(ownerAccount.store.getState().toast?.text ?? "Couldn't join")
    else {
      if (draft) rememberAnswers(identity, room, draft)
      routed?.finish()
      // A code made for a channel opens it once the room shows it.
      const landing = peek && 'ch' in peek && typeof peek.ch === 'string' ? peek.ch : null
      void p2pServer.open(room, landing)
    }
  }
  return (
    <Dialog title="P2P server" onClose={routed?.close ?? p2p.closeDialog} full>
      {!enabled ? (
        <Stack gap="md" align="start">
          <p className="text-sm text-on-surface-variant">
            Turn on peer-to-peer first: P2P servers live on their members&apos; devices.
          </p>
          <Button variant="filled" size="md" onClick={() => p2p.openDialog({ kind: 'enable' })}>
            Turn on P2P
          </Button>
        </Stack>
      ) : (
        <Stack gap="lg" look="@container">
          <Grid
            role="tablist"
            aria-label="Server action"
            cols={1}
            gap="2xs"
            look={routed ? undefined : 'auto-rows-fr @3xs:grid-cols-2'}
          >
            {(
              [
                ['create', 'Create'],
                ['join', 'Join with a code'],
              ] as const
            )
              .filter(([key]) => !routed || key === 'join')
              .map(([key, label]) => (
                <Tab
                  key={key}
                  selected={tab === key}
                  onClick={() => {
                    setTab(key)
                    setError(null)
                  }}
                >
                  {label}
                </Tab>
              ))}
          </Grid>
          <CoOwnerAsks />
          {tab === 'create' ? (
            <Stack gap="md">
              <Surface
                pad="md"
                tone="plain"
                radius="lg"
                row
                align="start"
                gap="md"
                text="sm"
                ink="muted"
                look="border border-dashed border-tertiary"
              >
                <FirstLine>
                  <Waypoints size={18} className="text-tertiary" aria-hidden />
                </FirstLine>
                <p>
                  A P2P server is stored only on its members&apos; devices: its channels, messages
                  and who may do what. There is no copy on the instance, and the instance
                  doesn&apos;t filter it.
                </p>
              </Surface>
              <p className="text-xs text-on-surface-variant">{IP_NOTE}</p>
              <NameInput
                autoFocus
                value={name}
                maxLength={p2p.limits().server.nameMax}
                onChange={e => setName(e.target.value)}
                onKeyDown={e => {
                  if (e.key === 'Enter' && name.trim() && !busy) void create()
                }}
                placeholder="Server name"
                aria-label="Server name"
                className={`${fieldCls} w-full`}
              />
              <p className="text-xs text-on-surface-variant">{OWNER_TEXT}</p>
              <CoOwnerPicker value={coOwners} onChange={setCoOwners} />
              {busy && coOwners.length > 0 && (
                <p role="status" className="text-xs text-on-surface-variant">
                  Waiting for co-owners to agree…
                </p>
              )}
              <FieldError message={error} />
              <DialogActions onCancel={routed?.close ?? p2p.closeDialog} size="md">
                <Button
                  variant="filled"
                  size="md"
                  onClick={() => void create()}
                  disabled={!name.trim() || busy}
                >
                  Create
                </Button>
              </DialogActions>
            </Stack>
          ) : (
            <Stack gap="md">
              {scan ? (
                <QrScan
                  label="Camera view for an invite code"
                  onCode={text => {
                    setCode(text)
                    setScan(false)
                  }}
                />
              ) : (
                <NameArea
                  autoFocus
                  value={code}
                  onChange={e => {
                    setCode(e.target.value)
                    setError(null)
                  }}
                  rows={4}
                  placeholder="Paste an invite code (rci1.…) or a server link (rcl1.…)"
                  aria-label="Invite code or server link"
                  className={codeAreaCls}
                />
              )}
              <Button onClick={() => setScan(s => !s)} place="self-start">
                {scan ? 'Paste instead' : 'Scan a QR code'}
              </Button>
              {code.trim() && !peek && (
                <FieldError message="This isn't a P2P server invite code." />
              )}
              {isLink && peek && (
                <Stack as="label" gap="2xs">
                  <span className="text-xs text-on-surface-variant">
                    Password, if the server has one
                  </span>
                  <NameInput
                    type="password"
                    value={password}
                    onChange={e => setPassword(e.target.value)}
                    autoComplete="off"
                    className={`${fieldCls} w-full`}
                  />
                </Stack>
              )}
              {peek && (
                <Surface pad="md" tone="base" radius="lg">
                  <Row gap="md">
                    <span className="flex size-10 shrink-0 items-center justify-center rounded-xl border-2 border-dashed border-tertiary font-semibold">
                      <Waypoints size={18} className="text-tertiary" />
                    </span>
                    <Stack gap="3xs" place="flex-1" look="wrap-anywhere">
                      <Row gap="xs" lineGap="3xs" wrap>
                        <Name
                          as="p"
                          of={roomName(peek.name)}
                          place="grow basis-32"
                          look="text-sm font-medium"
                        />
                        <P2pBadge />
                      </Row>
                      <p className="text-xs text-on-surface-variant">{NEEDS_INVITER}</p>
                    </Stack>
                  </Row>
                </Surface>
              )}
              <p data-p2p-needs-inviter className="text-xs text-on-surface-variant">
                {NEEDS_INVITER}. Your contact code and name go to whoever lets you in.{' '}
                {CODE_RETRY_TEXT}
              </p>
              <p className="text-xs text-on-surface-variant">{IP_NOTE}</p>
              <FieldError message={error} />
              <DialogActions onCancel={routed?.close ?? p2p.closeDialog} size="md">
                <Button
                  variant="filled"
                  size="md"
                  onClick={() => void join()}
                  disabled={!peek || busy || !ready}
                >
                  {busy ? 'Joining…' : 'Join'}
                </Button>
              </DialogActions>
            </Stack>
          )}
        </Stack>
      )}
    </Dialog>
  )
}

function P2pFolderDialogBody({ id, colorFirst = false }: { id: string; colorFirst?: boolean }) {
  const identity = useP2pApp()!
  const { p2pRail, p2p } = identity

  const folder = useP2p(s =>
    s.layout.servers.find((e): e is Folder => typeof e !== 'string' && e.id === id)
  )
  if (!folder) return null
  return (
    <EditFolderDialog
      peer
      folder={folder}
      colorFirst={colorFirst}
      placeholder="Folder name"
      onClose={p2p.closeDialog}
      onSave={(name, color) => {
        p2pRail.rename(id, name)
        p2pRail.setFolderColor(id, color)
      }}
    />
  )
}

export const ServerInviteDialog = withP2pIdentity(ServerInviteDialogBody)
export const ServerNewDialog = withP2pIdentity(ServerNewDialogBody)
export const P2pFolderDialog = withP2pIdentity(P2pFolderDialogBody)

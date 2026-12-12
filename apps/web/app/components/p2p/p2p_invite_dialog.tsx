'use client'
import { Name, NameArea, NameInput } from '../name'
import { p2pName, roomName } from '../../lib/names'
import { identityPerson } from '../../lib/people'
import { Button, Tab } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { client } from '../../lib/client/client'
import { useAccount } from '../../lib/client/react'
import { withP2pIdentity } from '../../lib/client/p2p_react'

import { useP2pApp, useP2p } from '../../lib/client/p2p_react'

import { useMemo, useState } from 'react'
import { Waypoints } from 'lucide-react'
import { NEEDS_INVITER } from '../../lib/p2p/app'
import { LINK_PREFIX } from '../../lib/p2p/server/types'
import { displayName } from '../../lib/p2p/contacts'
import { Dialog, FieldError, fieldCls } from '../ui'
import { FolderColorField } from '../folder_dialog'
import { KeyAvatar, P2pBadge } from './p2p_badge'
import { InviteSection } from '../invite_dialog'
import { P2pRoom } from '../../lib/place/place'
import { QrScan } from './qr_scan'
import { CoOwnerAsks, CoOwnerPicker } from './p2p_server_flows'
import { CODE_RETRY_TEXT, OWNER_TEXT } from '../../lib/p2p/flows'

const IP_NOTE =
  'Members you connect with can see your IP address unless you use relay only (Settings, Voice and P2P).'

// Invite codes of P2P servers: a code names the server, a secret and a few
// members who can let people in; it expires and can be revoked. Joining with one needs one of
// those members online.

const areaCls = `${fieldCls} w-full resize-none font-mono text-xs break-all md:text-xs`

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
                    <Row gap="md">
                      <KeyAvatar person={identityPerson(c.ik, 'contact')} size={32} />
                      <Name of={p2pName(displayName(c))} look="min-w-0 flex-1 truncate text-sm" />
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
                    </Row>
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
}: {
  tab?: NewTab
  code?: string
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
        <Stack gap="lg">
          <Row role="tablist" aria-label="Server action" gap="2xs" align="stretch" wrap>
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
          </Row>
          <CoOwnerAsks />
          {tab === 'create' ? (
            <Stack gap="md">
              <div className="rounded-xl border border-dashed border-tertiary text-sm text-on-surface-variant">
                <Surface pad="md" tone="plain" radius="none">
                  <Row gap="md" align="start">
                    <Waypoints size={18} className="shrink-0 text-tertiary" />
                    <p>
                      A P2P server is stored only on its members&apos; devices: its channels,
                      messages and who may do what. There is no copy on the instance, and the
                      instance doesn&apos;t filter it.
                    </p>
                  </Row>
                </Surface>
              </div>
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
              <Row gap="sm" justify="end">
                <Button size="md" onClick={routed?.close ?? p2p.closeDialog}>
                  Cancel
                </Button>
                <Button
                  variant="filled"
                  size="md"
                  onClick={() => void create()}
                  disabled={!name.trim() || busy}
                >
                  Create
                </Button>
              </Row>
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
                  className={areaCls}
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
                    <div className="min-w-0 flex-1">
                      <Name as="p" of={roomName(peek.name)} look="truncate text-sm font-medium" />
                      <p className="text-xs text-on-surface-variant">{NEEDS_INVITER}</p>
                    </div>
                    <P2pBadge />
                  </Row>
                </Surface>
              )}
              <p data-p2p-needs-inviter className="text-xs text-on-surface-variant">
                {NEEDS_INVITER}. Your contact code and name go to whoever lets you in.{' '}
                {CODE_RETRY_TEXT}
              </p>
              <p className="text-xs text-on-surface-variant">{IP_NOTE}</p>
              <FieldError message={error} />
              <Row gap="sm" justify="end">
                <Button size="md" onClick={routed?.close ?? p2p.closeDialog}>
                  Cancel
                </Button>
                <Button
                  variant="filled"
                  size="md"
                  onClick={() => void join()}
                  disabled={!peek || busy || !ready}
                >
                  {busy ? 'Joining…' : 'Join'}
                </Button>
              </Row>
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

  const folder = useP2p(s => s.layout.servers.find(e => typeof e !== 'string' && e.id === id))
  const [name, setName] = useState(typeof folder === 'object' ? (folder.name ?? '') : '')
  const [color, setColor] = useState(typeof folder === 'object' ? (folder.color ?? null) : null)
  if (!folder) return null
  const save = () => {
    p2pRail.rename(id, name)
    p2pRail.setFolderColor(id, color)
    p2p.closeDialog()
  }
  return (
    <Dialog title="Edit folder" onClose={p2p.closeDialog} compact>
      <Stack gap="xl">
        <Stack gap="lg">
          <input
            autoFocus={!colorFirst}
            value={name}
            maxLength={50}
            onChange={e => setName(e.target.value)}
            onKeyDown={e => {
              if (e.key === 'Enter') save()
            }}
            placeholder="Folder name"
            aria-label="Folder name"
            className={`${fieldCls} w-full`}
          />
          <FolderColorField color={color} onColor={setColor} tone="tertiary" />
        </Stack>
        <Row gap="sm" justify="end">
          <Button size="md" onClick={p2p.closeDialog}>
            Cancel
          </Button>
          <Button variant="filled" size="md" onClick={save}>
            Save
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

export const ServerInviteDialog = withP2pIdentity(ServerInviteDialogBody)
export const ServerNewDialog = withP2pIdentity(ServerNewDialogBody)
export const P2pFolderDialog = withP2pIdentity(P2pFolderDialogBody)

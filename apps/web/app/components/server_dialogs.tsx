'use client'
import { useStore as useAccountStore } from 'zustand'
import { createBlock, joinBlock, searchBlock, p2pBlock } from '../lib/policy'
import { RoomEventsDialog } from './room/room_events_dialog'
import { MoveDialog } from './move/move_dialog'
import { FollowDialog } from './channel_follows'
import { p2pName, roomName, serverName } from '../lib/names'
import type { P2pMatch } from '../lib/api/gen'
import { encodeLink } from '../lib/p2p/server/types'
import { ask, sendTo } from '../lib/asks'
import { Name, NameInput, NameSelect } from './name'
import { refusalOf, refusalView } from '../lib/api_errors'

import { PeerCodeDialog } from './p2p/peer_code_dialog'
import { openPeerLink, peerCode } from '../lib/client/peer_links'
import { SwitcherDialog } from './account_switcher'
import { AddInstanceDialog, AddInstanceFlow, useAddingAllowed } from './add_instance'
import { submittedLinkTarget, routeInstanceLink } from '../lib/client/instance_links'
import { allowsAccountOrigin } from '../lib/client/hosted_policy'
import { client } from '../lib/client/client'
import type { AccountSession } from '../lib/client/session'
import { accountStorage } from '../lib/client/keys'
import { readLocal } from '../lib/instances'
import type { ReactNode } from 'react'
import { useLiveSessions, useAccount } from '../lib/client/react'

import { Activity, useRef, useEffect, useState } from 'react'
import { errorText, useStore } from '../lib/store'
import type { ServerMatch } from '../lib/types'
import { enterKey } from '../lib/keys'
import { JOIN_NOTE, runJoinStep, type JoinStep } from '../lib/join_flow'
import { SHORT_PASSWORD, tooShort } from '../lib/passwords'
import { Button, ListRow, Tab, TextField } from './controls'
import { Row, Stack, Surface } from './layout'
import { Dialog, fieldCls, FieldError, smallFieldCls } from './ui'
import { ServerGlyph } from './server_rail'
import { AboutLine } from './server_about'
import { aboutText } from '../lib/server_about'
import { time } from '../lib/platform/time'
import { ops } from '../lib/asks'
import { HostedServer } from '../lib/place/place'
import { onboardingOf } from '../lib/place/onboarding'
import { useLive } from '../lib/place/react'
import { Refreshed, useAccountWork, useRefreshWhen } from './loaded'
import { JoinSteps } from './onboarding_join'
import { RemoteServers } from './remote/servers'
import { FedDirectorySearch } from './fed_directory'
import { directoryEnabled } from '../lib/fed/lookup'
import { homeHost, pastedJoin, supportsRemote } from '../lib/remote/servers'

// A server with no visible channels has no chat footer for its join banner.
function JoinWithoutChannel({ server }: { server: string }) {
  const account = useAccount()
  const at = onboardingOf(HostedServer.open(account, server))
  const close = useStore(s => s.closeDialog)
  const detail = useStore(s => s.servers[server])
  const [load, source] = useAccountWork(() => at.source.load(), [at], { everyMs: 30_000 })
  useRefreshWhen(source, useLive(at.revision))
  const actor = <Name of={serverName(detail ?? { name: server })} look="min-w-0 truncate text-sm" />
  return (
    <Refreshed load={load} known={null} what="joining steps">
      {(state, notice) => {
        const mine = state?.me
        if (detail && state && mine && (mine.state === 'pending' || mine.state === 'rules'))
          return (
            <JoinSteps
              key={state.rulesVersion}
              at={at}
              actor={actor}
              mine={mine}
              config={state.config}
              onDone={me => source.change(current => ({ ...current, me }))}
              onClose={close}
            />
          )
        return (
          <Dialog title="Finish joining" actor={actor} onClose={close}>
            {notice}
            {!detail ? (
              <p>This server is no longer available.</p>
            ) : !state ? (
              !notice && <p role="status">Loading joining steps…</p>
            ) : mine?.state === 'held' ? (
              <p role="status">A moderator has to let you in.</p>
            ) : (
              <Button
                variant="filled"
                onClick={() => {
                  close()
                  void account.store.getState().openServer(server)
                }}
              >
                Open server
              </Button>
            )}
          </Dialog>
        )
      }}
    </Refreshed>
  )
}

function AddServerDialog({
  join,
  locked,
  initial,
  owner,
  selecting,
  selectedAs,
  selection,
  picker,
}: {
  owner: AccountSession
  selection: React.RefObject<number>
  selecting: boolean
  selectedAs: AccountSession | null
  picker: ReactNode
  join?: string
  locked?: boolean
  initial?: 'create' | 'join'
}) {
  const acting = selectedAs ?? owner
  const {
    lifetime: { inSession },
  } = acting
  const { guest, createServer, joinServer, guestJoinServer } = acting.store.getState()
  const closeDialog = owner.store.getState().closeDialog
  const [initiatingIdentity] = useState(() =>
    acting === owner && owner.identities.coversView() ? (owner.identities.viewed() ?? null) : null
  )
  const [tab, setTab] = useState<'create' | 'join'>(guest || join ? 'join' : (initial ?? 'create'))
  const [name, setName] = useState(join ?? '')
  const [password, setPassword] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [step, setStep] = useState<JoinStep>(join && locked ? 'password' : 'name')
  const [taken, setTaken] = useState<{ id: string; taken: boolean } | null>(null)
  const [suggestions, setSuggestions] = useState<ServerMatch[]>([])
  const [rooms, setRooms] = useState<P2pMatch[]>([])
  const [unchecked, setUnchecked] = useState<string | null>(null)
  const creating = tab === 'create' && !guest
  const joining = !creating
  const id = name.trim().toLowerCase()
  const nameTaken = creating && taken?.id === id && taken.taken
  const blocked = useAccountStore(acting.store, creating ? createBlock : joinBlock)
  const noSearch = useAccountStore(acting.store, searchBlock)
  const directory = useAccountStore(acting.store, directoryEnabled)
  const peerEnabled = useAccountStore(acting.store, s => s.settings.p2p)
  const peerBlock = useAccountStore(acting.store, p2pBlock)
  const remote = useAccountStore(acting.store, supportsRemote)
  const remoteHome = useAccountStore(acting.store, homeHost) || acting.conn.host
  const remoteInvite = joining && remote ? pastedJoin(name, remoteHome) : null
  // Peer codes and links to other accounts do not join a hosted server here.
  const localBlock =
    joining && /^(?:rci1|rcp1)\./i.test(id)
      ? peerBlock
      : joining && id.includes('/')
        ? null
        : blocked

  useEffect(() => {
    setSuggestions([])
    setRooms([])
    setTaken(null)
    setUnchecked(null)
    if (
      blocked ||
      (joining && noSearch) ||
      selecting ||
      !id ||
      /^(?:rci1|rcp1)\./i.test(id) ||
      (joining && id.includes('/'))
    )
      return
    const controller = new AbortController()
    const mark = selection.current
    const valid = () =>
      !controller.signal.aborted &&
      selection.current === mark &&
      allowsAccountOrigin(acting.conn.origin) &&
      client.live().includes(acting)
    const timer = time().after(400, async () => {
      if (!valid()) return
      try {
        if (joining) {
          const site = acting.store.getState().settings
          const listings = !guest && site.p2p && site.p2p_listings && site.server_search !== false
          const [matches, found] = await Promise.all([
            sendTo(
              acting,
              ask.call(ops.search_servers, { query: { q: id }, signal: controller.signal })
            ),
            listings
              ? sendTo(
                  acting,
                  ask.call(ops.search_listings, { query: { q: id }, signal: controller.signal })
                ).catch(() => [])
              : [],
          ])
          if (valid()) {
            setSuggestions(matches)
            setRooms(found)
          }
        } else {
          const result = await sendTo(
            acting,
            ask.call(ops.server_available, { path: { name: id }, signal: controller.signal })
          )
          if (valid()) setTaken({ id, taken: !result.available })
        }
      } catch (error) {
        // The hint is optional: submit checks with the server again.
        if (valid()) setUnchecked(refusalView(refusalOf(error)).line)
      }
    })
    return () => {
      timer()
      controller.abort()
    }
  }, [id, joining, selecting, selection, acting, guest, blocked, noSearch, peerEnabled])

  // A listed P2P room: joined through its link, by the members' devices it names.
  const joinRoom = (r: P2pMatch) => {
    const code = encodeLink({ v: 1, room: r.room, name: r.name, peers: r.peers })
    openPeerLink(
      acting,
      { kind: 'invite', code },
      acting === owner ? initiatingIdentity : null,
      owner
    )
  }

  const rename = (value: string) => {
    setName(value)
    setStep('name')
    setPassword('')
    setError(null)
  }

  const submit = async () => {
    const trimmed = name.trim()
    if (
      !trimmed ||
      localBlock ||
      busy ||
      selecting ||
      !allowsAccountOrigin(acting.conn.origin) ||
      !client.live().includes(acting)
    )
      return
    if (/^(?:rci1|rcp1)\./i.test(trimmed)) {
      const peer = peerCode(trimmed)
      if (joining && peer) {
        openPeerLink(acting, peer, acting === owner ? initiatingIdentity : null, owner)
      } else setError('Enter a valid P2P code in the Join tab.')
      return
    }
    if (joining && trimmed.includes('/')) {
      const target = submittedLinkTarget(acting, trimmed)
      if (target) {
        closeDialog()
        await routeInstanceLink(owner, target, selectedAs)
        return
      }
    }
    setBusy(true)
    setError(null)
    const dialog = owner.store.getState().activeDialog
    const selected = selection.current
    const close = inSession(() => {
      setBusy(false)
      if (
        owner !== client.shown() ||
        owner.store.getState().activeDialog !== dialog ||
        selected !== selection.current
      )
        return
      closeDialog()
      if (acting !== owner) client.show(acting)
    })
    if (creating) {
      if (tooShort(password)) {
        setError(SHORT_PASSWORD)
        setBusy(false)
        return
      }
      try {
        await createServer(trimmed, password.trim() || undefined)
        close()
      } catch (e) {
        setError(errorText(e))
        setBusy(false)
      }
      return
    }
    const join = (server: string, pw?: string) =>
      guest ? guestJoinServer(server, pw) : joinServer(server, pw)
    const out = await runJoinStep(step, password, pw => join(trimmed, pw), errorText)
    if (out.done) {
      close()
      return
    }
    setStep(out.step)
    setError(out.error)
    setBusy(false)
  }

  return (
    <Dialog compact title={guest ? 'Join a server' : 'Add a server'} onClose={closeDialog}>
      <Stack gap="md">
        {picker}
        {!guest && (
          <Surface
            role="tablist"
            aria-label="Server action"
            pad="2xs"
            row
            tone="base"
            radius="full"
            align="stretch"
          >
            {(['create', 'join'] as const).map(t => (
              <Tab
                key={t}
                selected={tab === t}
                onClick={() => {
                  setTab(t)
                  setStep('name')
                  setError(null)
                }}
                place="flex-auto"
              >
                {t === 'create' ? 'Create' : 'Join'}
              </Tab>
            ))}
          </Surface>
        )}
        <Stack gap="md">
          <p className="text-sm text-on-surface-variant">
            {creating
              ? 'The server name doubles as its invite code.'
              : 'Enter a server name, or paste an invite link.'}
          </p>
          <Stack gap="sm">
            <Stack gap="2xs">
              <NameInput
                disabled={!!blocked && creating}
                autoFocus={step === 'name'}
                value={name}
                onChange={e => rename(e.target.value)}
                onKeyDown={e => {
                  if (enterKey(e)) void submit()
                }}
                placeholder={joining ? 'server name or invite link' : 'server name'}
                aria-label={joining ? 'Server name or invite link' : 'Server name'}
                aria-invalid={nameTaken}
                className={`w-full ${fieldCls}`}
              />
              {nameTaken && <p className="text-xs text-error">That name is taken</p>}
              {unchecked !== null && (
                <p role="status" className="text-xs text-on-surface-variant">
                  {joining
                    ? `Could not look for matching servers. ${unchecked} You can still enter the name.`
                    : `Could not check whether this name is free. ${unchecked} You can still try it.`}
                </p>
              )}
            </Stack>
            {joining &&
              !noSearch &&
              !blocked &&
              step === 'name' &&
              suggestions.some(s => s.name !== id) && (
                <Stack gap="2xs">
                  {suggestions
                    .filter(s => s.name !== id)
                    .slice(0, 5)
                    .map(s => (
                      <ListRow
                        key={s.name}
                        tone="muted"
                        onClick={() => rename(s.name)}
                        data-server-match={s.name}
                        leading={
                          <span className="flex size-8 shrink-0 items-center justify-center overflow-hidden rounded-xl bg-surface-container-highest text-sm font-semibold text-on-surface">
                            <ServerGlyph name={s.name} displayName={s.display_name} look={s} />
                          </span>
                        }
                        label={<Name of={serverName(s)} />}
                        description={<AboutLine text={aboutText(s.description)} oneLine />}
                      />
                    ))}
                </Stack>
              )}
            {joining &&
              peerEnabled &&
              !noSearch &&
              !blocked &&
              step === 'name' &&
              rooms.length > 0 && (
                <Stack gap="2xs">
                  {rooms.slice(0, 5).map((r, i) => (
                    <ListRow
                      key={`${r.room}:${i}`}
                      tone="muted"
                      onClick={() => joinRoom(r)}
                      data-p2p-match={r.room}
                      leading={
                        <span className="flex size-8 shrink-0 items-center justify-center overflow-hidden rounded-xl bg-surface-container-highest text-sm font-semibold text-on-surface">
                          <ServerGlyph name={r.room} displayName={r.name} />
                        </span>
                      }
                      label={<Name of={roomName(r.name)} />}
                      description={
                        <span className="text-xs text-on-surface-variant">
                          {r.mode === 'password'
                            ? 'P2P, password · Listed by '
                            : 'P2P · Listed by '}
                          <Name of={p2pName(r.listed_by)} />
                        </span>
                      }
                    />
                  ))}
                </Stack>
              )}
          </Stack>
          {(creating || step === 'password') && (
            <TextField
              disabled={!!localBlock}
              autoFocus={step === 'password'}
              type="password"
              value={password}
              onChange={e => setPassword(e.target.value)}
              onKeyDown={e => {
                if (enterKey(e)) void submit()
              }}
              placeholder={creating ? 'password (optional)' : 'password'}
              label={creating ? 'Password (optional)' : 'Server password'}
              labelShown={false}
            />
          )}
          {joining && !blocked && noSearch && (
            <p role="status" className="text-sm text-on-surface-variant">
              {noSearch}
            </p>
          )}
          {localBlock && (
            <p role="status" className="text-sm text-on-surface-variant">
              {localBlock}
            </p>
          )}
          {joining && <p className="text-xs text-on-surface-variant">{JOIN_NOTE}</p>}
          {joining && directory && step === 'name' && (
            <Button
              place="self-start"
              disabled={busy || selecting}
              onClick={() => {
                if (!allowsAccountOrigin(acting.conn.origin) || !client.live().includes(acting))
                  return
                closeDialog()
                if (acting !== owner) client.show(acting)
                acting.store
                  .getState()
                  .openDialog({ kind: 'add_server', tab: 'join', directory: true })
              }}
            >
              Search on another instance
            </Button>
          )}
          {joining && remote && (
            <Button
              place="self-start"
              variant={remoteInvite ? 'tonal' : 'text'}
              disabled={busy || selecting}
              onClick={() => {
                if (!allowsAccountOrigin(acting.conn.origin) || !client.live().includes(acting))
                  return
                closeDialog()
                if (acting !== owner) client.show(acting)
                acting.store.getState().openDialog({
                  kind: 'remote_servers',
                  invite: remoteInvite ? () => remoteInvite : undefined,
                })
              }}
            >
              {remoteInvite ? 'Join with this account' : 'Servers on other instances'}
            </Button>
          )}
          <FieldError message={error} />
        </Stack>
        <Row gap="sm" lineGap="2xs" justify="end" wrap>
          {joining && step === 'password' && (
            <Button size="md" onClick={() => rename(name)} place="mr-auto">
              Back
            </Button>
          )}
          <Button size="md" onClick={closeDialog}>
            Cancel
          </Button>
          <Button
            variant="filled"
            size="md"
            onClick={() => void submit()}
            disabled={
              !!localBlock ||
              busy ||
              selecting ||
              !name.trim() ||
              (step === 'password' && !password.trim())
            }
          >
            {creating ? 'Create' : remoteInvite ? 'Open on its site' : 'Join'}
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

function AccountServerDialog({
  join,
  locked,
  initial,
}: {
  join?: string
  locked?: boolean
  initial?: 'create' | 'join'
}) {
  const owner = useAccount()
  const sessions = useLiveSessions()
  const allowed = useAddingAllowed()
  const [selectedAs, setSelectedAs] = useState<AccountSession | null>(null)
  const acting = selectedAs ?? owner
  const selection = useRef(0)
  const [switching, setSwitching] = useState<AccountSession | null>(null)
  const [switchError, setSwitchError] = useState('')
  const [adding, setAdding] = useState(false)
  const choices = sessions.filter(a => {
    if (!allowsAccountOrigin(a.conn.origin)) return false
    if (a === owner || a.store.getState().me || a.store.getState().guest) return true
    const target = a.credentialTarget
    const keys = accountStorage(a.conn)
    return target === null
      ? readLocal(keys.key('rchat_guest')) === '1'
      : typeof target === 'string' && !!readLocal(keys.token(target))
  })
  const close = owner.store.getState().closeDialog
  const dialog = owner.store.getState().activeDialog
  const lostActor = !choices.includes(acting) || (!!switching && !choices.includes(switching))
  useEffect(() => {
    if (lostActor && owner.store.getState().activeDialog === dialog) {
      selection.current++
      close()
    }
  }, [lostActor, close, owner, dialog])
  if (lostActor) return null
  const addModal = adding && (
    <Dialog full title="Add an instance" onClose={() => setAdding(false)}>
      <AddInstanceFlow
        stay
        onCancel={() => setAdding(false)}
        onDone={a => {
          setAdding(false)
          close()
          client.show(a)
        }}
      />
    </Dialog>
  )
  const picker =
    !locked && (choices.length > 1 || allowed) ? (
      <label className="flex text-sm">
        <Row as="span" gap="sm" place="flex-1">
          As
          <NameSelect
            aria-label="As"
            value={(switching ?? acting).renderKey}
            className={`min-w-0 flex-1 ${smallFieldCls}`}
            onChange={async e => {
              const mark = ++selection.current
              setSwitchError('')
              setSwitching(null)
              if (e.target.value === 'another') {
                setAdding(true)
                return
              }
              const next = choices.find(s => s.renderKey === Number(e.target.value))
              if (!next || !allowsAccountOrigin(next.conn.origin)) return
              setSwitching(next)
              if (!next.store.getState().me && !next.store.getState().guest)
                await next.store.getState().bootstrap()
              if (mark !== selection.current) return
              setSwitching(null)
              if (
                allowsAccountOrigin(next.conn.origin) &&
                client.live().includes(next) &&
                (next.store.getState().me || next.store.getState().guest)
              )
                setSelectedAs(next)
              else setSwitchError('Sign in again to use that account.')
            }}
          >
            {choices.map(a => (
              <option key={a.renderKey} value={a.renderKey}>
                {a.store.getState().me?.username ?? a.credentialTarget ?? 'Guest'} · {a.conn.host}
              </option>
            ))}
            {allowed && <option value="another">Another instance…</option>}
          </NameSelect>
          {switchError && (
            <span role="alert" className="text-error">
              {switchError}
            </span>
          )}
        </Row>
      </label>
    ) : null
  return (
    <>
      {addModal}
      <Activity mode={adding ? 'hidden' : 'visible'}>
        <AddServerDialog
          key={acting.renderKey}
          owner={owner}
          selectedAs={selectedAs}
          selecting={!!switching}
          selection={selection}
          picker={picker}
          join={join}
          locked={locked}
          initial={initial}
        />
      </Activity>
    </>
  )
}
export function ServerDialogs() {
  const dialog = useStore(s => s.activeDialog)
  const close = useStore(s => s.closeDialog)
  if (dialog?.kind === 'add_server' && dialog.directory)
    return (
      <Dialog compact title="Search on another instance" onClose={close}>
        <FedDirectorySearch />
      </Dialog>
    )
  if (dialog?.kind === 'remote_servers') return <RemoteServers request={dialog} />
  if (dialog?.kind === 'room_events') {
    const { place, channel, eventId } = dialog
    const identity = place.kind === 'p2pRoom' ? place.app.localId : ''
    const key = JSON.stringify([place.account.renderKey, identity, place.id, channel, eventId])
    return <RoomEventsDialog key={key} place={place} channel={channel} eventId={eventId} />
  }
  if (dialog?.kind === 'join_steps')
    return <JoinWithoutChannel key={dialog.server} server={dialog.server} />
  if (dialog?.kind === 'following')
    return <FollowDialog key={dialog.pane + dialog.server + dialog.channel} request={dialog} />
  if (dialog?.kind === 'peer_code')
    return <PeerCodeDialog key={dialog.request.id} request={dialog.request} />
  if (dialog?.kind === 'account_switcher') return <SwitcherDialog initialManage={!!dialog.manage} />
  if (dialog?.kind === 'move') return <MoveDialog initial={dialog.role} />
  if (dialog?.kind === 'add_instance')
    return (
      <AddInstanceDialog
        initialOrigin={dialog.origin}
        initialUsername={dialog.username}
        initialCode={dialog.signupCode?.()}
      />
    )
  return dialog?.kind === 'add_server' ? (
    <AccountServerDialog
      key={`${dialog.join ?? ''}:${dialog.locked ? 1 : 0}:${dialog.tab ?? ''}`}
      join={dialog.join}
      locked={dialog.locked}
      initial={dialog.tab}
    />
  ) : null
}

'use client'
import { Name } from '../name'
import { p2pName, roomName } from '../../lib/names'
import { PeerActorTag } from '../view_actor'
import { withP2pIdentity } from '../../lib/client/p2p_react'

import { useP2pApp, useP2p } from '../../lib/client/p2p_react'

import { useAccount } from '../../lib/client/react'

import { useEffect, type ReactNode } from 'react'
import { Crown } from 'lucide-react'
import { type ServerTab } from '../../lib/p2p/app'
import { OWNER_TEXT } from '../../lib/p2p/flows'
import { P } from '../../lib/p2p/state'
import type { ServerView } from '../../lib/p2p/server'
import { ownsP2pServer } from '../../lib/p2p/server/types'
import { Row, Stack, Surface } from '../layout'
import { ServerSettingsPage } from '../server_settings_page'
import { StorageSettings } from '../storage_settings'
import { deviceKeyNote, p2pSeal, storeRegister } from '../../lib/sealing'
import { inShell } from '../../lib/platform'
import { MemberAvatar } from './p2p_badge'
import { ServerColorsField } from '../server_colors_field'
import { ServerNotices } from './p2p_server_flows'
import { PlaceProvider } from '../../lib/place/react'
import { P2pRoom } from '../../lib/place/place'
import { ServerProfilesMode } from './p2p_server_profile'
import {
  UPGRADE_CO_OWNERS,
  UPGRADE_CONFIRM,
  UPGRADE_KEEPS,
  upgradeChanges,
  upgradeOffered,
} from '../../lib/p2p_upgrade'
import { Button } from '../controls'
import { sharedSection } from '../settings_sections'
import { OverviewSection } from '../overview_section'
import { MemberSearchSection } from '../member_search_section'
import { AutomationDeviceSetting, runsAutomations } from './automation_device'
import { P2pMemberListSettings } from './p2p_member_list'
import { P2pVisitorsSection } from './p2p_visitors'

// Settings of a P2P server. Every change is a signed state event that members check against
// the server's rules; what someone may not change shows read-only.

const can = (v: ServerView, bit: number) => v.me === 'join' && (v.perms & bit) !== 0

// A member's name in plain text (confirm bodies), unless streamer mode is on.

const Note = ({ children }: { children: ReactNode }) => (
  <p className="text-xs text-on-surface-variant">{children}</p>
)

function Overview({ v }: { v: ServerView }) {
  const identity = useP2pApp()!
  const { memberName } = identity

  const me = useP2p(s => s.me)
  const edit = can(v, P.ManageServer)
  return (
    <Stack gap="md">
      <OverviewSection place={P2pRoom.open(identity, v.id)} />
      {edit && <P2pColors v={v} />}
      <Stack gap="2xs">
        <p className="text-sm">Server profiles</p>
        <ServerProfilesMode v={v} />
        {!edit && <Note>Only members with Manage server can change this.</Note>}
      </Stack>
      <Stack gap="2xs">
        <p className="text-sm">Member list</p>
        <P2pMemberListSettings v={v} />
      </Stack>
      {runsAutomations(v, me) && <AutomationDeviceSetting v={v} />}
      <Note>
        This server is stored on its members&apos; devices. {v.joined}{' '}
        {v.joined === 1 ? 'member' : 'members'}, {v.online} online now.
      </Note>
      <Stack gap="2xs">
        <p className="text-sm">{v.owners.length > 1 ? 'Owners' : 'Owner'}</p>
        <Stack as="ul" gap="sm">
          {v.owners.map(ik => (
            <Row as="li" key={ik} gap="sm">
              <MemberAvatar members={v.members} ik={ik} size={24} />
              <Name of={p2pName(memberName(v.id, ik), ik === me)} look="min-w-0 truncate text-sm" />
              <Crown size={14} className="shrink-0 text-tertiary" aria-hidden />
            </Row>
          ))}
        </Stack>
        <Note>{OWNER_TEXT}</Note>
      </Stack>
      <P2pStorage v={v} />
      <UpgradeOffer v={v} />
    </Stack>
  )
}

// The header's banner and name colors of a room, for who may change them.
function P2pColors({ v }: { v: ServerView }) {
  const { p2pServer } = useP2pApp()!
  const me = useP2p(s => s.me)
  return (
    <ServerColorsField
      head={{
        name: roomName(v.name, ownsP2pServer(v, me)),
        logo: false,
        peer: true,
        stored: false,
        line: `${v.online} of ${v.joined} online`,
        canInvite: false,
        canSet: true,
      }}
      preview={v.channels
        .filter(c => c.kind !== 'voice' && !c.gone)
        .slice(0, 2)
        .map(c => c.name)}
      saved={v.colors}
      nameEditable
      save={async change => {
        if ((await p2pServer.setColors(v.id, change)) === null)
          throw new Error("Couldn't save the colors.")
      }}
    />
  )
}

// The upgrade to the current rules, with what it brings: a sole owner makes the new copy from
// here.
function UpgradeOffer({ v }: { v: ServerView }) {
  const ownerAccount = useAccount()
  const { p2pServer } = useP2pApp()!
  const me = useP2p(s => s.me)
  if (!upgradeOffered(v.rules) || v.readOnly || v.upgraded || v.me !== 'join') return null
  return (
    <Stack data-p2p-upgrade gap="sm" align="start">
      <p className="text-sm">Upgrade</p>
      <Note>A newer version of P2P servers adds:</Note>
      <Stack as="ul" gap="2xs">
        {upgradeChanges(v.rules).map(line => (
          <li key={line} className="text-xs text-on-surface-variant">
            {line}
          </li>
        ))}
      </Stack>
      <Note>{UPGRADE_KEEPS}</Note>
      {me && v.owners.length === 1 && v.owner === me ? (
        <Button
          onClick={() =>
            ownerAccount.store.getState().askConfirm({
              title: 'Upgrade server?',
              body: UPGRADE_CONFIRM,
              confirm: 'Upgrade',
              action: () => void p2pServer.transfer(v.id, me),
            })
          }
        >
          Upgrade server
        </Button>
      ) : (
        <Note>{UPGRADE_CO_OWNERS}</Note>
      )}
    </Stack>
  )
}

// What this device does with encrypted storage; whether it can keep a device key is asked when
// the settings open.
export function useSealFacts() {
  const { p2pServer } = useP2pApp()!
  const facts = useP2p(s => s.seal)
  useEffect(() => {
    void p2pServer.checkSealKey().catch(() => {})
  }, [p2pServer])
  return facts
}

// "Encrypt stored messages" of a P2P server: owners and members with Manage server turn it on
// or off for every member's device. Where the site requires it and the server's own switch is
// off, "Encrypt earlier messages" is this device's alone.
function P2pStorage({ v }: { v: ServerView }) {
  const { p2pServer } = useP2pApp()!
  const facts = useSealFacts()
  const allowed = can(v, P.ManageServer)
  const state = p2pSeal({
    store: v.store,
    siteForced: facts.everything,
    deviceKey: facts.available,
    allowed,
  })
  const shared = storeRegister(v.store).on
  const earlier = (alsoOn: boolean): Promise<unknown> =>
    alsoOn || (shared && allowed)
      ? p2pServer.setStore(v.id, true, true)
      : Promise.resolve(p2pServer.sealEarlierHere(v.id))
  return (
    <StorageSettings
      state={state}
      place="p2p"
      onSwitch={on => p2pServer.setStore(v.id, on).then(() => undefined)}
      note={deviceKeyNote(facts.durable, inShell())}
      earlierStep={(close, alsoOn) => (
        <Row gap="sm" justify="end">
          <Button onClick={close}>Cancel</Button>
          <Button
            variant="filled"
            onClick={() =>
              void earlier(alsoOn).then(done => {
                if (done !== null) close()
              })
            }
          >
            {alsoOn ? 'Turn on' : 'Encrypt'}
          </Button>
        </Row>
      )}
    />
  )
}

function TabBody({ v, room, tab }: { v: ServerView; room: string; tab: string }) {
  const identity = useP2pApp()!
  const place = P2pRoom.open(identity, room)
  return (
    <Surface pad="2xs" tone="plain" radius="none">
      {sharedSection(place, tab) ?? (
        <>
          {tab === 'overview' && <Overview key={v.name} v={v} />}
          {tab === 'members' && <MemberSearchSection place={place} />}
          {tab === 'visitors' && <P2pVisitorsSection v={v} />}
        </>
      )}
    </Surface>
  )
}

function ServerSettingsDialogBody({ room, tab: first }: { room: string; tab?: ServerTab }) {
  const identity = useP2pApp()!
  const v = useP2p(s => s.servers[room])
  if (!v) return null
  return (
    <PlaceProvider place={P2pRoom.open(identity, room)}>
      <ServerSettingsPage
        first={first ?? null}
        render={tab => <TabBody v={v} room={room} tab={tab} />}
        actor={<PeerActorTag header />}
        lead={
          <div className="empty:hidden">
            <ServerNotices v={v} flush />
          </div>
        }
      />
    </PlaceProvider>
  )
}

export const ServerSettingsDialog = withP2pIdentity(ServerSettingsDialogBody)

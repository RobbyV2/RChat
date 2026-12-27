'use client'

import { useEffect, useRef, useState } from 'react'
import { plural } from '../lib/bytes'
import { UNAVAILABLE } from '../lib/capabilities'
import { useAccount, useStore } from '../lib/client/react'
import {
  meshConnector,
  type MeshRules,
  type MeshConnector,
  NEED_ACCOUNT,
  nodeLabel,
  nodeRate,
  type MeshLink,
} from '../lib/mesh'
import { meshApi, type MeshDevice, type MeshDevices } from '../lib/mesh_api'
import { networkRules } from '../lib/network_rules'
import { meshSpaces, pairNode, unpairNode, type MeshReview } from '../lib/mesh_pair'
import { inShell } from '../lib/platform'
import { Button } from './controls'
import { Covered } from './covered'
import { Row, Stack } from './layout'
import { Loaded, useAccountSource, useAction, useRequest } from './loaded'
import { MeshPreview } from './mesh_budget'
import { meshSerialMqtt } from '../lib/mesh_serial'
import { webBluetoothMesh, meshBluetoothMqtt } from '../lib/mesh_bluetooth'
import { MeshDownlinkSettings } from './mesh_downlink'
import { MeshConsentForm } from './mesh_pairing'
import { SettingNotes } from './settings_fields'
import { useConfirmation } from './sso/use_confirmation'
import { Dialog, DialogActions, FieldError } from './ui'

function PairNode({
  site,
  reload,
  rules,
}: {
  site: MeshDevices
  reload: () => void
  rules: MeshRules
}) {
  const account = useAccount()
  const current = useConfirmation()
  const shared = useStore(s => s.e2ee.device?.shared)
  const action = useAction()
  const [paired, setPaired] = useState<{ id: number; readOnly: number } | null>(null)
  const [review, setReview] = useState<MeshReview | null>(null)
  const pending = useRef<AbortController | null>(null)
  const active = useRef<MeshLink | null>(null)
  const release = () => {
    pending.current?.abort()
    pending.current = null
    active.current?.close()
    active.current = null
  }
  useEffect(() => release, [])
  const wired = meshConnector()
  const bluetooth = webBluetoothMesh()
  if (!wired && !bluetooth)
    return (
      <p>
        {inShell()
          ? 'This build cannot connect to a Meshtastic node.'
          : 'Use a browser with Web Serial or Web Bluetooth support, or a compatible app.'}
      </p>
    )
  if (shared) return <p>Mesh pairing requires a personal device.</p>

  const begin = (connect: MeshConnector) =>
    action.run(async () => {
      if (!current()) return
      const controller = new AbortController()
      pending.current = controller
      const signal = AbortSignal.any([controller.signal, account.lifetime.sessionMark()])
      try {
        const link = await connect(signal)
        if (!current() || signal.aborted) return link.close()
        active.current = link
        const node = await link.read(signal)
        if (!current() || signal.aborted) return release()
        const rate = Math.max(nodeRate(rules, node), site.rate_secs)
        setReview({
          site,
          node: { ...node },
          rate,
          link,
          rules,
          signal,
          current,
          spaces: meshSpaces(account.store.getState()),
        })
      } catch (error) {
        release()
        throw error
      }
    })
  const close = () => {
    release()
    setReview(null)
    action.fail(null)
  }
  return (
    <>
      <p className="text-sm">
        For USB or Bluetooth, set up an encrypted secondary RChat channel in Meshtastic first.
        Select the node only when you are ready to check its settings.
      </p>
      <Row gap="sm" wrap>
        {wired && (
          <Button variant="tonal" busy={action.busy && !review} onClick={() => begin(wired)}>
            {inShell() ? 'Connect a node...' : 'Connect by USB...'}
          </Button>
        )}
        {bluetooth && (
          <Button variant="tonal" busy={action.busy && !review} onClick={() => begin(bluetooth)}>
            Connect by Bluetooth...
          </Button>
        )}
      </Row>
      {paired && paired.readOnly > 0 && site.devices.some(d => d.id === paired.id) && (
        <p role="status">
          You can read but cannot send in {plural(paired.readOnly, 'paired space')}.
        </p>
      )}
      {!review && <FieldError message={action.error} />}
      {review && (
        <Dialog
          title="Set up mesh"
          onClose={() => {
            if (!action.busy) close()
          }}
          top
        >
          <FieldError message={action.error} />
          <MeshConsentForm
            node={review.node}
            serialMqtt={meshSerialMqtt(review.link) ?? meshBluetoothMqtt(review.link)}
            rate={review.rate}
            spaces={review.spaces}
            cancel={close}
            busy={action.busy}
            submit={(changes, scopes) =>
              void action.run(async () => {
                if (!review.current() || review.signal.aborted) return close()
                const result = await pairNode(account, review, changes, scopes)
                if (review.current()) {
                  setPaired(result)
                  close()
                  reload()
                }
              })
            }
          />
        </Dialog>
      )}
    </>
  )
}

function DeviceRow({ device, reload }: { device: MeshDevice; reload: () => void }) {
  const account = useAccount()
  const current = useConfirmation()
  const [confirm, setConfirm] = useState(false)
  const action = useAction()
  const close = () => {
    setConfirm(false)
    action.fail(null)
  }
  const unpair = () =>
    action.run(async () => {
      if (!current()) return
      await unpairNode(account, device, account.lifetime.sessionMark())
      if (current()) {
        close()
        reload()
      }
    })
  return (
    <Row gap="sm" wrap>
      <p>
        Paired node <Covered what="address">{nodeLabel(device.node_num)}</Covered>
        {' in '}
        {plural(device.scopes.length, 'space')}
      </p>
      <Button variant="danger" onClick={() => setConfirm(true)}>
        Disconnect
      </Button>
      {confirm && (
        <Dialog
          title="Disconnect this node?"
          onClose={() => {
            if (!action.busy) close()
          }}
          top
        >
          <p>
            Disconnect <Covered what="address">{nodeLabel(device.node_num)}</Covered> from all its
            spaces. Disconnecting another session's device also replaces the mesh keys it received.
          </p>
          <FieldError message={action.error} />
          <DialogActions onCancel={close} busy={action.busy} focus>
            <Button variant="filled-danger" busy={action.busy} onClick={unpair}>
              Disconnect
            </Button>
          </DialogActions>
        </Dialog>
      )}
    </Row>
  )
}

function Devices() {
  const [load, source] = useAccountSource(meshApi.devices, [])
  const network = useRequest(networkRules, [])
  const reload = () => source.refresh()
  return (
    <Loaded load={load} what="paired mesh nodes">
      {site => (
        <Stack gap="sm">
          <p>
            At least {plural(site.rate_secs, 'second')} between messages. Messages held for more
            than {plural(site.days_kept, 'day')} aren't sent.
          </p>
          {!site.devices.length && <p>No nodes paired with this account.</p>}
          {site.devices.map(device => (
            <DeviceRow key={device.id} device={device} reload={reload} />
          ))}
          <MeshDownlinkSettings devices={site.devices} />
          <Loaded load={network} what="mesh tools">
            {rules =>
              rules ? (
                <>
                  <PairNode site={site} reload={reload} rules={rules} />
                  <MeshPreview rules={rules} />
                </>
              ) : (
                <p>{UNAVAILABLE}</p>
              )
            }
          </Loaded>
          <Button onClick={reload}>Refresh status</Button>
        </Stack>
      )}
    </Loaded>
  )
}

function AccountMesh() {
  const [open, setOpen] = useState(false)
  return (
    <SettingNotes>
      <p className="text-sm text-on-surface-variant">
        Meshtastic carries short text over LoRa. Photos and files need an internet connection.
      </p>
      <Row gap="sm">
        <Button onClick={() => setOpen(!open)} aria-expanded={open}>
          {open ? 'Hide mesh settings' : 'Manage mesh'}
        </Button>
      </Row>
      {open && <Devices />}
    </SettingNotes>
  )
}

export function MeshSettings() {
  const account = useAccount()
  const user = useStore(s => (s.guest ? null : s.me?.username))
  return user ? (
    <AccountMesh key={JSON.stringify([account.renderKey, user])} />
  ) : (
    <SettingNotes>
      <p>{NEED_ACCOUNT}</p>
    </SettingNotes>
  )
}

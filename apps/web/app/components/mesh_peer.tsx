'use client'

import { useEffect, useRef, useState } from 'react'
import { useP2pApp } from '../lib/client/p2p_react'
import { useCountdown } from '../lib/countdown'
import {
  meshBudget,
  nodeRate,
  TOO_LONG,
  type MeshConnector,
  type MeshLink,
  type MeshNode,
} from '../lib/mesh'
import { meshBluetoothMqtt, webBluetoothMesh } from '../lib/mesh_bluetooth'
import { bindScope, eligible, type Destination, type PeerScope } from '../lib/mesh_peer/access'
import { PeerRoom, type PeerLine } from '../lib/mesh_peer/room'
import { peerRules, type PeerRules } from '../lib/mesh_peer/rules'
import { meshSerialMqtt, webSerialMesh } from '../lib/mesh_serial'
import { p2pName } from '../lib/names'
import type { P2pApp } from '../lib/p2p/app/runtime'
import type { Session } from '../lib/p2p/session'
import { wakuMeshAvailable } from '../lib/waku'
import { WakuNodeChoice } from '../lib/waku/choice'
import { Button, TextArea } from './controls'
import { Covered } from './covered'
import { Row, Stack } from './layout'
import { useAction } from './loaded'
import { MeshStatus } from './mesh_pairing'
import { Name } from './name'
import { SettingSwitch } from './settings_fields'
import { Dialog, FieldError } from './ui'

interface Selection {
  link: MeshLink
  node: MeshNode
  rules: PeerRules
}

function Participant({
  app,
  session,
  target,
}: {
  app: P2pApp
  session: Session
  target: Destination
}) {
  const remote = session.remote
  if (!remote) return null
  const name = target.ch ? app.servers?.nameOf(remote.ik, target.room) : app.node?.nameOf(remote.ik)
  return (
    <>
      <Name of={p2pName(name || 'Peer')} />
      <Covered what="value"> ({remote.dk.slice(0, 10)})</Covered>
    </>
  )
}

function Conversation({
  room,
  scope,
  lines,
}: {
  room: PeerRoom
  scope: PeerScope
  lines: PeerLine[]
}) {
  const [text, setText] = useState('')
  const [budget, setBudget] = useState(() => ({ text: '', ...meshBudget(room.rules, '', null) }))
  useEffect(
    () =>
      scope.app.owner.time.after(150, () => {
        setBudget({ text, ...meshBudget(room.rules, text, null) })
      }),
    [room, scope, text]
  )
  const [until, setUntil] = useState(0)
  const wait = useCountdown(until) / 1000
  const [relay, setRelay] = useState(false)
  const [available, setAvailable] = useState(() => wakuMeshAvailable(scope.app.owner))
  const action = useAction()
  const grant = scope.current()
  if (!grant) return null
  return (
    <Stack gap="sm">
      <p>
        Connected to <Participant app={scope.app} session={scope.session} target={scope.target} />.
        These temporary keys were exchanged directly with the selected device.
      </p>
      <p className="text-sm text-on-surface-variant">
        Messages here are temporary. Closing this panel ends the link and clears this view. A radio
        write does not confirm delivery.
      </p>
      <div role="log" aria-label="Local mesh messages" className="max-h-52 overflow-y-auto">
        {lines.map(line => (
          <p key={line.hash} className="whitespace-pre-wrap wrap-anywhere">
            <span className="text-xs text-on-surface-variant">
              {line.mine ? 'You' : 'Peer'} · Sent over mesh, not yet confirmed
            </span>
            <Covered what="preview" as="span">
              {'\n'}
              {line.text}
            </Covered>
          </p>
        ))}
      </div>
      {grant.send ? (
        <>
          <TextArea
            label="Mesh text"
            rows={2}
            maxLength={4000}
            value={text}
            disabled={action.busy}
            onChange={e => setText(e.target.value)}
            spellCheck={false}
          />
          <p role="status" className="text-sm text-on-surface-variant">
            {budget.text !== text
              ? 'Checking length...'
              : budget.left === undefined || budget.left < 0
                ? text.trim()
                  ? TOO_LONG
                  : 'Enter a message.'
                : `${budget.left} ${budget.left === 1 ? 'byte' : 'bytes'} left`}
          </p>
          {wait > 0 && <p role="status">Next mesh message in {wait} s</p>}
          <Button
            variant="filled"
            busy={action.busy}
            disabled={wait > 0 || budget.text !== text || !budget.fits}
            onClick={() =>
              void action.run(async () => {
                const next = await room.send(text)
                setUntil(next)
                setText('')
              })
            }
          >
            Send over mesh
          </Button>
        </>
      ) : (
        <p>You can read this channel over mesh, not send.</p>
      )}
      {grant.receive && (
        <WakuNodeChoice
          account={scope.app.owner}
          active={relay}
          onChange={on => {
            setAvailable(on)
            if (!on) {
              room.stopRelay()
              setRelay(false)
            }
          }}
        />
      )}
      {grant.receive && (relay || available) && (
        <SettingSwitch
          label="Relay through private Waku"
          hint="Share authenticated encrypted radio packets from this peer with your approved private node. Uses data and battery."
          disabled={action.busy}
          value={relay}
          onChange={enabled =>
            void action.run(async () => {
              if (enabled) await room.startRelay()
              else room.stopRelay()
              setRelay(enabled)
            })
          }
        />
      )}
      <FieldError message={action.error} />
    </Stack>
  )
}

function Connect({
  app,
  target,
  dismiss,
}: {
  app: P2pApp
  target: Destination
  dismiss: () => void
}) {
  const [peers, setPeers] = useState(() => eligible(app, target))
  const [scope, setScope] = useState<PeerScope | null>(null)
  const [selection, setSelection] = useState<Selection | null>(null)
  const [room, setRoom] = useState<PeerRoom | null>(null)
  const [lines, setLines] = useState<PeerLine[]>([])
  const [stopped, setStopped] = useState('')
  const action = useAction()
  const lifetime = useRef<AbortController | null>(null)
  const selected = useRef<MeshLink | null>(null)
  const close = () => {
    lifetime.current?.abort()
    dismiss()
  }
  useEffect(() => {
    const controller = new AbortController()
    lifetime.current = controller
    return () => {
      controller.abort()
      selected.current?.close()
    }
  }, [])
  const choose = (connect: MeshConnector) =>
    action.run(async () => {
      const signal = lifetime.current?.signal
      if (!scope || !signal) return
      scope.check()
      signal.throwIfAborted()
      const link = await connect(AbortSignal.any([signal, scope.mark]))
      try {
        signal.throwIfAborted()
        const node = await link.read(signal)
        const rules = await peerRules()
        signal.throwIfAborted()
        scope.check()
        nodeRate(rules, node)
        if (!link.peer || (meshSerialMqtt(link) ?? meshBluetoothMqtt(link)) !== false)
          throw new Error(
            'Peer mesh needs a supported node with MQTT sharing off. Check the node in Meshtastic.'
          )
        selected.current = link
        setSelection({ link, node, rules })
      } catch (error) {
        link.close()
        throw error
      }
    })
  const start = () =>
    action.run(async () => {
      const signal = lifetime.current?.signal
      if (!scope || !selection || !signal) return
      const opened = await PeerRoom.start(
        scope,
        selection.rules,
        selection.link,
        selection.node,
        signal,
        line => setLines(prev => [...prev.slice(-99), line]),
        reason => {
          selected.current?.close()
          setStopped(reason)
          setLines([])
        }
      )
      if (!signal.aborted) setRoom(opened)
    })
  const usb = webSerialMesh()
  const bluetooth = webBluetoothMesh()
  return (
    <Dialog title="Peer mesh" onClose={close} top>
      <Stack gap="sm">
        {stopped ? (
          <p role="alert">{stopped}</p>
        ) : room && scope ? (
          <Conversation room={room} scope={scope} lines={lines} />
        ) : !scope ? (
          <>
            <p>
              Choose one connected device. Both people must open mesh here and choose each other
              before going offline.
            </p>
            {!peers.length && <p>No eligible peer device is connected in this conversation.</p>}
            {peers.map(session => (
              <Button
                key={session.remote?.dk}
                variant="tonal"
                onClick={() => void action.run(() => setScope(bindScope(app, target, session)))}
              >
                <Participant app={app} target={target} session={session} />
              </Button>
            ))}
            <Button onClick={() => setPeers(eligible(app, target))}>Refresh devices</Button>
          </>
        ) : (
          <>
            <p>
              Use mesh with <Participant app={app} target={target} session={scope.session} /> in
              this conversation only.
            </p>
            <p>
              Use an existing encrypted RChat secondary channel with MQTT off. Your node can
              announce the name and location set in Meshtastic. RChat leaves its settings unchanged.
            </p>
            {selection ? (
              <>
                <MeshStatus
                  node={selection.node}
                  rate={nodeRate(selection.rules, selection.node)}
                />
                <p>
                  Exchange temporary keys over the authenticated peer session and listen on this
                  radio. Only pressing Send over mesh transmits a message.
                </p>
                <Button variant="filled" busy={action.busy} onClick={start}>
                  Exchange keys and listen
                </Button>
                {action.busy && <p role="status">Waiting for the other device...</p>}
              </>
            ) : (
              <Row gap="sm" wrap>
                {usb && (
                  <Button disabled={action.busy} onClick={() => void choose(usb)}>
                    Connect USB
                  </Button>
                )}
                {bluetooth && (
                  <Button disabled={action.busy} onClick={() => void choose(bluetooth)}>
                    Connect Bluetooth
                  </Button>
                )}
              </Row>
            )}
          </>
        )}
        <FieldError message={action.error} />
        <Button onClick={close}>{room ? 'Disconnect' : 'Cancel'}</Button>
      </Stack>
    </Dialog>
  )
}

export function PeerMesh({ chat }: { chat: Destination }) {
  const app = useP2pApp()
  const [opened, setOpened] = useState<string | null>(null)
  if (!app || (!webSerialMesh() && !webBluetoothMesh())) return null
  const key = JSON.stringify([app.owner.renderKey, app.localId, chat.room, chat.ch, chat.peer])
  return (
    <Row gap="sm">
      <Button onClick={() => setOpened(key)}>Peer mesh</Button>
      {opened === key && (
        <Connect key={key} app={app} target={chat} dismiss={() => setOpened(null)} />
      )}
    </Row>
  )
}

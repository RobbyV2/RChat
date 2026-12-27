'use client'

import { useState } from 'react'
import { plural } from '../lib/bytes'
import { useCountdown } from '../lib/countdown'
import { nodeLabel, type MeshConsent, type MeshNode } from '../lib/mesh'
import type { MeshSpace } from '../lib/mesh_pair'
import { Button, CheckRow } from './controls'
import { Covered } from './covered'
import { Stack } from './layout'
import { Name } from './name'
import { SettingSwitch } from './settings_fields'
import { DialogActions, Masked } from './ui'

export function MeshStatus({ node, rate }: { node: MeshNode; rate: number }) {
  const wait = useCountdown(node.nextMessageAt ?? 0) / 1000
  return (
    <Stack gap="xs">
      <p className="text-sm font-medium">
        Node <Covered what="address">{nodeLabel(node.number)}</Covered> ({node.link})
      </p>
      {node.heard !== undefined && <p>Heard {plural(node.heard, 'node')}</p>}
      {node.gatewayHops !== undefined && <p>Nearest gateway {plural(node.gatewayHops, 'hop')}</p>}
      <p>
        Preset {node.preset}. One short text every {plural(rate, 'second')}.
      </p>
      {wait > 0 && <p role="status">Next mesh message in {wait} s</p>}
    </Stack>
  )
}

export function MeshConsentForm({
  node,
  rate,
  spaces,
  serialMqtt,
  busy,
  cancel,
  submit,
}: {
  node: MeshNode
  rate: number
  spaces: MeshSpace[]
  serialMqtt?: boolean
  busy: boolean
  cancel: () => void
  submit: (changes: MeshConsent, scopes: string[]) => void
}) {
  const [mqtt, setMqtt] = useState(false)
  const [selected, select] = useState<string[]>([])
  return (
    <Stack gap="sm">
      <MeshStatus node={node} rate={rate} />
      {serialMqtt === undefined ? (
        <p>Setup adds the RChat channel to this node and pairs it with your instance.</p>
      ) : (
        <p>
          Pair the existing RChat channel with your instance. The {node.link} connection leaves your
          node settings unchanged.
        </p>
      )}
      <p>
        Choose up to 32 spaces. Only hosted text channels and DMs without end-to-end encryption are
        available.
      </p>
      {spaces.map(({ scope, name, channel }) => {
        const checked = selected.includes(scope)
        return (
          <CheckRow
            key={scope}
            checked={checked}
            disabled={busy || (!checked && selected.length >= 32)}
            onChange={on => select(on ? [...selected, scope] : selected.filter(s => s !== scope))}
            label={
              <>
                <Name of={name} />
                {channel && (
                  <Covered what="channel">
                    {' '}
                    #<Masked text={channel} />
                  </Covered>
                )}
              </>
            }
          />
        )
      })}
      {!spaces.length && <p>Open an eligible channel or DM first.</p>}
      {serialMqtt === false ? (
        <p>Community gateway uploads are off on this node.</p>
      ) : (
        <SettingSwitch
          label="Allow community gateways to upload your messages"
          hint={
            serialMqtt
              ? 'This node already allows MQTT for all channels. Confirm to continue, or turn off ok_to_mqtt in Meshtastic and reconnect.'
              : 'Turns on ok_to_mqtt for your mesh messages.'
          }
          value={mqtt}
          onChange={setMqtt}
          disabled={busy}
        />
      )}
      <p>Your instance sees which gateway heard your node.</p>
      <p>
        Your node announces the name and position you set in the Meshtastic app. RChat doesn't
        change them.
      </p>
      <p>LoRa carries short text only. Messages can take minutes to reach a gateway.</p>
      <DialogActions onCancel={cancel} busy={busy} focus>
        <Button
          variant="filled"
          busy={busy}
          disabled={!selected.length || (serialMqtt !== undefined && mqtt !== serialMqtt)}
          onClick={() => submit({ addRchatChannel: true, okToMqtt: mqtt }, selected)}
        >
          Set up
        </Button>
      </DialogActions>
    </Stack>
  )
}

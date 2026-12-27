'use client'

import { sendTo } from '../lib/asks'
import { useAccount, useStore } from '../lib/client/react'
import { nodeLabel } from '../lib/mesh'
import type { MeshDevice } from '../lib/mesh_api'
import { meshSpaces } from '../lib/mesh_pair'
import {
  changeDownlink,
  channelLimit,
  downlinkDevice,
  readDownlinks,
  type Downlinks,
} from '../lib/mesh_serial/downlink'
import { CheckRow } from './controls'
import { Covered } from './covered'
import { Stack } from './layout'
import { Loaded, useAccountSource, useAction } from './loaded'
import { Name } from './name'
import { useConfirmation } from './sso/use_confirmation'
import { FieldError, Masked } from './ui'

type Props = { devices: readonly MeshDevice[] }

function Choices({ devices }: Props) {
  const account = useAccount()
  const current = useConfirmation()
  const action = useAction()
  const [load, source] = useAccountSource(readDownlinks, [devices])
  const state = useStore()

  const change = (device: MeshDevice, value: Downlinks, scope: string, enabled: boolean) =>
    action.run(async () => {
      if (!current()) return
      if (enabled && !meshSpaces(account.store.getState()).some(s => s.scope === scope))
        throw new Error('This space is no longer available.')
      const next = await sendTo(
        account,
        changeDownlink(device, value, scope, enabled, account.lifetime.sessionMark())
      )
      if (!current()) return
      if (next.device !== device.id || next.scopes.includes(scope) !== enabled) {
        source.refresh()
        throw new Error('The node or its delivery choices changed. Check the current settings.')
      }
      source.change(() => next)
    })

  return (
    <Loaded load={load} what="mesh downlink choices">
      {value => {
        if (value.device === null) return <p>No node is paired with this session.</p>
        const device = downlinkDevice(devices, value)
        if (!device) return <p>Refresh status to see the current node and its spaces.</p>
        const spaces = new Map(meshSpaces(state).map(space => [space.scope, space]))
        return (
          <Stack gap="xs">
            <p className="text-sm font-medium">
              Downlink to <Covered what="address">{nodeLabel(device.node_num)}</Covered>
            </p>
            <p className="text-sm text-on-surface-variant">
              Receive new text over radio after a gateway hears your node. Choose DMs and up to
              three text channels. Delivery uses shared airtime.
            </p>
            {device.scopes.map(scope => {
              const space = spaces.get(scope)
              const checked = value.scopes.includes(scope)
              const full = channelLimit(value, scope)
              return (
                <CheckRow
                  key={scope}
                  checked={checked}
                  disabled={action.busy || (!checked && (!space || full))}
                  line={
                    !space && !checked
                      ? 'Open this space to check access first.'
                      : full
                        ? 'Turn off another channel first.'
                        : undefined
                  }
                  onChange={on => void change(device, value, scope, on)}
                  label={
                    space ? (
                      <>
                        <Name of={space.name} />
                        {space.channel && (
                          <Covered what="channel">
                            {' '}
                            #<Masked text={space.channel} />
                          </Covered>
                        )}
                      </>
                    ) : (
                      <Covered what="place">
                        {scope.startsWith('c') ? 'Channel' : 'DM'} {scope.slice(1)}
                      </Covered>
                    )
                  }
                />
              )
            })}
            <FieldError message={action.error} />
          </Stack>
        )
      }}
    </Loaded>
  )
}

export function MeshDownlinkSettings({ devices }: Props) {
  const user = useStore(s => (s.guest ? null : s.me?.username))
  const account = useAccount()
  return user && devices.length ? (
    <Choices key={JSON.stringify([account.renderKey, user])} devices={devices} />
  ) : null
}

'use client'

import { useEffect, useRef, useState } from 'react'
import { Button } from '../../components/controls'
import { Covered } from '../../components/covered'
import { Stack } from '../../components/layout'
import type { AccountSession } from '../client/session'
import { str } from '../schema'
import { defineSetting, fieldCodec } from '../settings'
import { chooseWakuNode, wakuChoices, type Choice } from './provider'

// The preferred label is local to the account. Never persist authorization,
// a session handle, an address, a topic or the active state of the relay.
const preferred = defineSetting({
  scope: 'account',
  key: (owner: string) => 'rchat_waku_node:' + owner,
  ...fieldCodec('choice', str({ max: 64 }), ''),
})
const label = (node: Choice) => node.name + ' · cluster ' + node.cluster + ' · shard ' + node.shard

export function WakuNodeChoice({
  account,
  active,
  onChange,
}: {
  account: AccountSession
  active: boolean
  onChange: (available: boolean) => void
}) {
  const [nodes, setNodes] = useState<Choice[] | null>(null)
  const [selected, setSelected] = useState<Choice | null>(null)
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState('')
  const pending = useRef<AbortController | null>(null)
  const release = useRef<(() => void) | null>(null)
  const owner = JSON.stringify([account.conn.origin, account.id])
  const mark = account.lifetime.sessionMark()

  useEffect(
    () => () => {
      pending.current?.abort()
      const stop = release.current
      release.current = null
      stop?.()
    },
    [account, mark]
  )

  async function load() {
    if (busy || active || mark.aborted) return
    const controller = new AbortController()
    pending.current = controller
    const signal = AbortSignal.any([controller.signal, mark])
    setBusy(true)
    setMessage('')
    try {
      const choices = await wakuChoices(account, signal)
      if (!signal.aborted) {
        setNodes(choices)
        if (!choices.length) setMessage('No private node is assigned to this account.')
      }
    } catch {
      if (!signal.aborted) setMessage('Private Waku nodes are unavailable.')
    } finally {
      if (!signal.aborted) setBusy(false)
    }
  }

  function select(node: Choice) {
    if (active || mark.aborted || !nodes?.includes(node)) return
    const stop = chooseWakuNode(account, node, () => {
      if (release.current !== stop || mark.aborted) return
      release.current = null
      setSelected(null)
      setNodes(null)
      setMessage('The Waku connection ended. Choose a node to start again.')
      onChange(false)
    })
    if (!stop) {
      setMessage('This node is unavailable for this account.')
      return
    }
    release.current = stop
    preferred.write(account.conn, label(node), owner)
    setSelected(node)
    setMessage('')
    onChange(true)
  }

  const saved = nodes && preferred.read(account.conn, owner)
  return (
    <Stack gap="xs">
      {selected ? (
        <>
          <p>
            My Waku node · <Covered what="value">{label(selected)}</Covered>
          </p>
          {!active && (
            <Button
              onClick={() => {
                release.current?.()
                preferred.clear(account.conn, owner)
                setMessage('')
              }}
            >
              Forget this node
            </Button>
          )}
        </>
      ) : (
        <>
          <Button disabled={active} busy={busy} onClick={() => void load()}>
            Choose a private Waku node
          </Button>
          {!!nodes?.length && (
            <>
              <p className="text-sm text-on-surface-variant">
                Your instance and its private node can see encrypted packets, daily topics and
                timing. Choose a node for up to one hour, then turn on relay separately.
              </p>
              {nodes.map(node => (
                <Button key={node.selection} disabled={busy || active} onClick={() => select(node)}>
                  Use <Covered what="value">{label(node)}</Covered>
                  {saved === label(node) ? ' (last used)' : ''}
                </Button>
              ))}
            </>
          )}
        </>
      )}
      {message && <p role="status">{message}</p>}
    </Stack>
  )
}

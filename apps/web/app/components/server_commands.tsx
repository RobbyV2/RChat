'use client'

import { useEffect } from 'react'
import { commandAction } from '../lib/actions/server_commands'
import { defineAction } from '../lib/actions/registry'
import { client } from '../lib/client/client'
import { useAccount } from '../lib/client/react'
import { commands } from '../lib/place/commands'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { usePlaceOnScreen } from '../lib/place/react'

// Puts the server commands of the place on screen into the palette while channel `channel` is
// shown, and asks for them again each time the palette opens. A run's answer shows as a toast.
export function ServerCommands({ channel, server }: { channel: string; server: string }) {
  const place = usePlaceOnScreen()
  const acct = useAccount()
  useEffect(() => {
    if (!place || (place.kind !== 'hostedServer' && place.kind !== 'p2pRoom')) return
    const at = featureAt(commands, place)
    if (isUnsupported(at)) return
    let live = true
    let off: (() => void)[] = []
    let request = 0
    const load = () => {
      const current = ++request
      void at.list().then(
        list => {
          if (!live || current !== request) return
          off.forEach(f => f())
          off = list
            .filter(c => c.channels === null || c.channels.includes(channel))
            .map(c =>
              defineAction(
                commandAction(c, {
                  acct,
                  at,
                  place: place.id,
                  server,
                  channel,
                  here: () => live,
                  peer: place.kind === 'p2pRoom' ? place.app : undefined,
                })
              )
            )
        },
        () => {}
      )
    }
    load()
    const refresh =
      place.kind === 'hostedServer'
        ? acct.store.subscribe((state, before) => {
            if (state.commandsRev[place.server] !== before.commandsRev[place.server]) load()
          })
        : undefined
    const unsubscribe = client.palette.store.subscribe((next, prev) => {
      if (next.open && !prev.open) load()
    })
    return () => {
      live = false
      unsubscribe()
      refresh?.()
      off.forEach(f => f())
    }
  }, [place, acct, channel, server])
  return null
}

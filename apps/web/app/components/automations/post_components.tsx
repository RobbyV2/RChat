'use client'

import type { Feedback } from '../../lib/actions/types'
import { useState } from 'react'
import type { Component } from '../../lib/automation_components'
import { heldState } from '../../lib/automation_components'
import { featureAt, isUnsupported } from '../../lib/place/feature'
import { automationsOf, type AutomationsPlace } from '../../lib/place/automations'
import { panels, type PanelsAt } from '../../lib/place/panels'
import { usePlaceOnScreen } from '../../lib/place/react'
import type { Message } from '../../lib/types'
import { Loaded, useSource } from '../loaded'
import { OnlyYouRow } from '../only_you'
import { ComponentsView } from './components_view'
import { GiveawayCard } from './giveaway_card'

const WORKING = 'Working'

function Panel({
  at,
  m,
  event,
  place,
}: {
  at: PanelsAt
  m: Message
  event: string | undefined
  place: AutomationsPlace
}) {
  // A draw and its reroll can share the same second-resolution edit timestamp.
  const [load, source] = useSource(() => at.of(m, event), [at, m.id, m.edited_at, m.content, event])
  const [waiting, setWaiting] = useState<Record<string, string>>({})
  const [answer, setAnswer] = useState<Feedback | null>(null)
  const go = (rows: Component[][], cid: string, values: string[], giveaway = false) => {
    const c = rows.flat().find(x => x.cid === cid)
    if (c?.type === 'button' && c.do === 'link') return at.openLink(c.url)
    if (c?.type === 'button' && c.do === 'jump') return at.openChannel(String(c.channel))
    setWaiting(w => ({ ...w, [cid]: WORKING }))
    void at
      .press(m, event, cid, values, giveaway)
      .then(feedback => {
        setAnswer(feedback.text || feedback.open ? feedback : null)
        source.refresh()
      })
      .finally(() =>
        setWaiting(w => {
          const { [cid]: _, ...rest } = w
          return rest
        })
      )
  }
  return (
    <Loaded load={load} skeleton={null} empty={null} what="the buttons">
      {panel =>
        panel && (
          <>
            {panel.giveaway ? (
              <GiveawayCard
                draw={panel.giveaway}
                at={automationsOf(place)}
                busy={!!Object.keys(waiting).length}
                disabled={at.disabled()}
                press={cid => go([], cid, [], true)}
                refresh={source.refresh}
              />
            ) : (
              <ComponentsView
                rows={panel.rows}
                {...heldState(panel.rows, panel.held)}
                disabled={at.disabled()}
                waiting={waiting}
                onPress={cid => go(panel.rows, cid, [])}
                onPick={(cid, values) => go(panel.rows, cid, values)}
              />
            )}
            {answer && (
              <OnlyYouRow
                text={answer.text}
                onOpen={answer.open?.run}
                onDismiss={() => setAnswer(null)}
              />
            )}
          </>
        )
      }
    </Loaded>
  )
}

// The buttons and menus under an automation's post in a server or a room, and what a press
// answers, for the viewer alone.
export function PostComponents({ m, event }: { m: Message; event?: string }) {
  const place = usePlaceOnScreen()
  if (!place || (place.kind !== 'hostedServer' && place.kind !== 'p2pRoom')) return null
  const at = featureAt(panels, place)
  if (isUnsupported(at)) return null
  return <Panel at={at} m={m} event={event} place={place} />
}

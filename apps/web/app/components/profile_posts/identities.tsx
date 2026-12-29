'use client'

import type { ReactNode } from 'react'
import { Circle, CircleDot, Square, SquareCheck } from 'lucide-react'
import { client } from '../../lib/client/client'
import { AccountProvider } from '../../lib/client/react'
import { P2pProvider } from '../../lib/client/p2p_react'
import { accountLabel } from '../../lib/names'
import type { FeedReader } from '../../lib/profile_posts/readers'
import { available } from '../../lib/profile_posts/timeline'
import { formatQualified } from '../../lib/qualified'
import { useRadioKeys, useToggleKeys } from '../choice_keys'
import { Button, Chip } from '../controls'
import { Row, Stack } from '../layout'
import { Name } from '../name'
import type { OpenPerson } from './people'
import { PeerAuthor } from './post'

export function Scope({ reader, children }: { reader: FeedReader; children: ReactNode }) {
  if (!reader.current()) return null
  return (
    <AccountProvider session={reader.account}>
      <P2pProvider identity={reader.app}>{children}</P2pProvider>
    </AccountProvider>
  )
}

export function ReaderName({ reader }: { reader: FeedReader }) {
  const account = reader.account
  const username = account.store.getState().me?.username
  if (!username || !reader.current()) return null
  return (
    <Row as="span" place="min-w-0" gap="xs" wrap>
      {reader.app && (
        <>
          P2P <PeerAuthor ik={reader.source.viewer!} />
        </>
      )}
      <Name
        of={accountLabel(formatQualified(username, account.conn.host))}
        before="@"
        dir="ltr"
        look="wrap-anywhere"
      />
    </Row>
  )
}

// Open the native profile as the identity that was permitted to see this row.
// A disappeared account or replacement key must never fall back to the foreground.
export function openAs(reader: FeedReader, close: () => void): OpenPerson {
  return ({ author, user }, anchor) => {
    if (!reader.visible(author)) return
    if (reader.app ? !!user : user?.username !== author) return
    const point = anchor.getBoundingClientRect()
    const { account, app } = reader
    if (!client.show(account) || !reader.visible(author)) return
    close()
    if (client.shown() !== account || !reader.visible(author)) return
    if (app) {
      account.identities.show(app)
      if (account.identities.viewed() !== app || !reader.visible(author)) return
      if (author === reader.source.viewer)
        account.store.getState().openDialog({ kind: 'settings', section: 'p2p' })
      else app.p2p.openDialog({ kind: 'contact', ik: author })
    } else if (user) {
      account.store.getState().openProfile(user, null, point.right, point.top)
    }
  }
}

export function IdentityPicker({
  readers,
  keys,
  initial,
  multiple,
  label,
  labelShown = true,
  change,
}: {
  readers: FeedReader[]
  keys: string[]
  initial: string | undefined
  multiple: boolean
  label: string
  labelShown?: boolean
  change: (keys: string[]) => void
}) {
  const eligible = (reader: FeedReader) =>
    !!reader.source.viewer && (multiple ? available(reader, 'following') : reader.current())
  const choices = readers.filter(eligible)
  const initialReader = choices.find(reader => reader.key === initial)
  // A combined view never implicitly picks an actor, even if one account goes away.
  const selected = multiple || keys.length === 1 ? keys : []
  const options = choices.map(reader => ({ value: reader.key }))
  const toggles = useToggleKeys(options, selected[0])
  const radios = useRadioKeys(options, selected[0])
  const navigation = multiple ? toggles : radios
  if (!choices.length) return null

  const connectedKeys = () => choices.filter(eligible).map(r => r.key)
  const pick = (reader: FeedReader) => {
    if (!eligible(reader)) return
    if (!multiple) return change([reader.key])
    const next = new Set(selected)
    if (next.has(reader.key)) next.delete(reader.key)
    else next.add(reader.key)
    change(connectedKeys().filter(key => next.has(key)))
  }

  return (
    <Stack gap="xs">
      <Row gap="xs" justify="between" wrap look="empty:hidden">
        {labelShown && <span className="text-sm font-medium wrap-anywhere">{label}</span>}
        {multiple && choices.length > 1 && (
          <Row gap="2xs" wrap>
            <Button place="max-w-full" onClick={() => change(connectedKeys())}>
              All identities
            </Button>
            {initialReader && (
              <Button
                place="max-w-full"
                onClick={() => eligible(initialReader) && change([initialReader.key])}
              >
                Current only
              </Button>
            )}
          </Row>
        )}
      </Row>
      <Row
        {...navigation.group}
        role={multiple ? 'toolbar' : 'radiogroup'}
        aria-label={label}
        gap="xs"
        wrap
      >
        {choices.map((reader, index) => {
          const on = selected.includes(reader.key)
          return (
            <Scope key={reader.key} reader={reader}>
              <Chip
                {...navigation.item(index)}
                as={multiple ? 'toggle' : 'radio'}
                on={on}
                icon={multiple ? (on ? SquareCheck : Square) : on ? CircleDot : Circle}
                plain
                onClick={() => pick(reader)}
              >
                <ReaderName reader={reader} />
              </Chip>
            </Scope>
          )
        })}
      </Row>
    </Stack>
  )
}

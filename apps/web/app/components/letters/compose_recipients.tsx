'use client'

import { useId, useState, type ReactNode, type RefObject } from 'react'
import { useAccount } from '../../lib/client/react'
import { fieldLabelLook } from '../../lib/controls'
import { isGuestName } from '../../lib/guest_voice'
import { composing } from '../../lib/keys'
import { addressTokens, hostedAddresses } from '../../lib/letters/address'
import { labelWith, personCalled, personName } from '../../lib/names'
import type { Field } from '../../lib/p2p/letters/objects'
import { asAccount, shownUser, type Person } from '../../lib/people'
import { AutocompletePopup, useAutocomplete } from '../autocomplete'
import { InputChip, TextField } from '../controls'
import { Row, Stack } from '../layout'
import { Name, useNameLabels } from '../name'
import { UserAvatar } from '../user_avatar'

const names = { to: 'To', cc: 'Cc', bcc: 'Bcc' } as const
const placeholders = {
  to: 'Username or name@instance',
  cc: 'Other visible recipients',
  bcc: 'Hidden from other recipients',
}

export type AddressMove = { field: Field; index: number; raw: string }

// The form owns one string, including an unfinished address. Committing a
// token only changes how the field presents it, never the envelope or draft.
export function ComposeRecipients({
  field,
  value,
  input,
  error,
  hint,
  excluded,
  host,
  change,
  next,
  action,
  children,
  dragging,
  move,
}: {
  field: Field
  value: string
  input: RefObject<HTMLInputElement | null>
  error: string | null
  hint: string
  excluded: string[]
  host: string
  change: (value: string) => void
  next: () => void
  action?: ReactNode
  children?: ReactNode
  dragging: RefObject<AddressMove | null>
  move: (target: Field, source: AddressMove) => void
}) {
  const owner = useAccount()
  const say = useNameLabels()
  const id = useId()
  const [focus, setFocus] = useState(false)
  const [committed, commit] = useState<string | null>(null)
  const split = committed === value ? value.length : value.search(/[^,;\s]*$/u)
  const chips = addressTokens(value.slice(0, split))
  const tail = value.slice(split)
  const replace = (parts: string[], text: string) => {
    commit(null)
    change([...parts, text].join(', '))
  }
  const finish = () => {
    // The delivery list already treats a local username and its qualified
    // address as one recipient. Show one removable chip for that same person.
    const parsed = hostedAddresses(value, host)
    if (!parsed.error && parsed.values.length < addressTokens(value).length) {
      const unique = parsed.values.join(', ')
      change(unique)
      commit(unique)
    } else commit(value)
  }
  const ac = useAutocomplete<Person>({
    scope: focus && tail.startsWith('@') && !tail.slice(1).includes('@') && !say.hiding ? id : null,
    query: tail.slice(1),
    search: query => {
      // Only the signed-in account's already loaded contacts. Typing never
      // queries another instance about a name or exposes a Bcc address.
      const s = owner.store.getState()
      const needle = query.toLowerCase()
      const seen = new Set([s.me?.username, ...excluded])
      const users: Person[] = []
      const offer = (person: Person) => {
        const { username, display_name } = person
        if (seen.has(username) || isGuestName(username) || s.blocked[username]) return
        if (
          !username.toLowerCase().includes(needle) &&
          !display_name.toLowerCase().includes(needle)
        )
          return
        const parsed = hostedAddresses(username, host)
        if (parsed.error || parsed.values.length !== 1) return
        seen.add(username)
        users.push(person)
      }
      for (const f of s.friends.list) {
        offer(asAccount(f.user, 'friend'))
        if (users.length === 6) return users
      }
      for (const dm of s.dms) {
        if (!dm.closed && !dm.is_self) offer(asAccount(dm.other, 'dm'))
        if (users.length === 6) return users
      }
      for (const cache of Object.values(s.members)) {
        for (const member of cache.list) {
          offer(shownUser(member, member.profile))
          if (users.length === 6) return users
        }
      }
      return users
    },
    onAccept: person => {
      replace([...chips, person.username], '')
      input.current?.focus()
    },
  })
  const invalid = error && !ac.open
  return (
    <Stack
      gap="2xs"
      place="min-w-0"
      onDragOver={event => {
        if (!dragging.current) return
        event.preventDefault()
        event.dataTransfer.dropEffect = 'move'
      }}
      onDrop={event => {
        if (!dragging.current) return
        event.preventDefault()
        event.stopPropagation()
        move(field, dragging.current)
        dragging.current = null
        input.current?.focus()
      }}
    >
      <Row gap="xs" justify="between" wrap>
        <label className={fieldLabelLook} htmlFor={id + '-input'}>
          {names[field]}
        </label>
        {action}
      </Row>
      <Stack gap="none" place="relative min-w-0">
        <TextField
          id={id + '-input'}
          data-letter-compose-to={field === 'to' ? '' : undefined}
          ref={input}
          label={names[field]}
          labelShown={false}
          value={tail}
          autoComplete="off"
          autoCapitalize="none"
          autoCorrect="off"
          enterKeyHint="next"
          spellCheck={false}
          placeholder={chips.length ? 'Add another recipient' : placeholders[field]}
          role="combobox"
          aria-autocomplete="list"
          aria-expanded={ac.open}
          aria-controls={ac.open ? id : undefined}
          aria-activedescendant={ac.open ? id + '-' + ac.active : undefined}
          aria-describedby={invalid ? id + '-error' : hint}
          wrong={!!invalid}
          onFocus={() => setFocus(true)}
          onBlur={() => {
            setFocus(false)
            finish()
          }}
          onChange={event => replace(chips, event.target.value)}
          onKeyDown={event => {
            if (composing(event) || event.ctrlKey || event.metaKey || event.altKey) return
            if (ac.onKeyDown(event)) return
            if (event.key === 'Backspace' && !tail && chips.length) {
              event.preventDefault()
              replace(chips.slice(0, -1), chips[chips.length - 1])
            } else if (event.key === 'Enter') {
              event.preventDefault()
              finish()
              if (!error) next()
            }
          }}
        />
        <AutocompletePopup
          id={id}
          below
          title="People on this account"
          ac={ac}
          keyOf={person => person.username}
          render={person => (
            <>
              <UserAvatar person={person} size={28} />
              <Name of={personName(person)} withUsername fit="line" />
            </>
          )}
        />
      </Stack>
      {invalid && (
        <p id={id + '-error'} className="text-xs text-error">
          {error}
        </p>
      )}
      {!!chips.length && (
        <Row gap="2xs" wrap>
          {chips.map((raw, index) => {
            const parsed = hostedAddresses(raw, host)
            const name = personCalled(parsed.error ? raw : (parsed.values[0] ?? raw))
            return (
              <span
                key={index + '-' + raw}
                className="inline-flex min-w-0 max-w-full"
                draggable
                onDragStart={event => {
                  dragging.current = { field, index, raw }
                  event.dataTransfer.effectAllowed = 'move'
                  event.dataTransfer.setData('application/x-rchat-letter-recipient', 'move')
                }}
                onDragEnd={() => {
                  dragging.current = null
                }}
              >
                <InputChip
                  remove={{
                    label: labelWith`Remove ${say(name)}`,
                    run: () => {
                      replace(
                        chips.filter((_, i) => i !== index),
                        tail
                      )
                      input.current?.focus()
                    },
                  }}
                >
                  <Name of={name} />
                </InputChip>
              </span>
            )
          })}
        </Row>
      )}
      {children}
    </Stack>
  )
}

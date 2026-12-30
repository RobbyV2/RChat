'use client'

import { useCallback, useEffect, useRef, useState } from 'react'
import { randomHex } from '../../lib/bytes'
import { localLetterRecipient } from '../../lib/letters/navigation'
import { useAccount, useStore } from '../../lib/client/react'
import { draftCount, draftKey, draftStorage, type StoredDraft } from '../../lib/letters/drafts'
import { LETTER_PAGE_SIZE } from '../../lib/letters/remote'
import { Inset, Stack, Surface } from '../layout'
import { Loaded, More, useAction, usePages } from '../loaded'
import { FieldError } from '../ui'
import { LetterRules } from './letter_rules'
import { ScheduledLetters } from './scheduled_letters'
import { LetterList, rowFromSummary } from './letter_list'
import { ThreadActions } from './thread_actions'
import { OfflineLetters } from './offline'
import { MailPanes } from './mail_panes'
import { MailReader } from './mail_reader'
import { useMailBack } from './mail_history'
import { MailEditor, reopenDraft, type MailAccount, type Compose } from './mail_editor'
import {
  MailFolders,
  MailToolbar,
  FOLDERS,
  filterRows,
  type Folder,
  type MailFilter,
} from './mail_folders'
import { LetterDrafts } from './mail_drafts'

interface LettersPanelProps extends MailAccount {
  onClose?: () => void
  expanded?: boolean
  composeIntent?: number
  composeRecipient?: string
}

type Section = 'drafts' | 'scheduled' | 'offline' | 'rules'

export function LettersPanel(props: LettersPanelProps) {
  const owner = useAccount()
  return (
    <AccountLetters
      key={owner.renderKey + draftKey(props.home, props.account, 'panel')}
      {...props}
    />
  )
}

function AccountLetters({
  service,
  account,
  home,
  storage: rawStorage,
  onClose,
  expanded = false,
  composeIntent = 0,
  composeRecipient,
}: LettersPanelProps) {
  const owner = useAccount()
  const session = owner.lifetime.sessionMark()
  const storage = draftStorage(rawStorage, session)
  const context = { account, home, storage, service }
  const clock = owner.time
  const root = useRef<HTMLElement>(null)
  const origin = useRef<HTMLElement | null>(null)
  const pending = useRef<AbortController | null>(null)
  const consumed = useRef(composeIntent)
  const [folder, setFolder] = useState<Folder>('inbox')
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState<MailFilter>('all')
  const [selected, setSelected] = useState<string | null>(null)
  const [restore, setRestore] = useState<string | null>(null)
  const [section, setSection] = useState<Section>()
  // The initial request may be consumed by the page after this render.
  // A profile always starts a fresh, editable letter. Never borrow a To
  // or a private envelope from a different draft.
  const requestedEditor = (): Compose | null => {
    if (composeRecipient === undefined) return 'new'
    const recipient = localLetterRecipient(owner, composeRecipient)
    if (
      !recipient ||
      session.aborted ||
      owner.conn.origin !== home ||
      owner.store.getState().me?.username !== account
    )
      return null
    return { slot: 'to:' + randomHex(16), recipient }
  }
  const [compose, setCompose] = useState<Compose | null>(() =>
    composeIntent > 0 ? requestedEditor() : null
  )
  const [intentNotice, setIntentNotice] = useState<string | null>(
    composeIntent > 0 && !compose ? 'This profile is unavailable for a new letter.' : null
  )
  const [revision, bump] = useState(0)
  const [refreshReader, reload] = useState(0)
  const [filing, setFiling] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)
  const [drafts, setDrafts] = useState(() => draftCount(storage, home, account))
  const countDrafts = () => setDrafts(draftCount(storage, home, account))
  const canSchedule = useStore(s => s.settings.scheduled_messages)
  const draftAction = useAction()
  const pinAction = useAction()
  const [list, source] = usePages(
    async (cursor, signal) => {
      const offset = Number(cursor)
      const items = await service.list(folder, offset, signal)
      return { items, next: items.length < LETTER_PAGE_SIZE ? null : String(offset + items.length) }
    },
    letter => letter.cid,
    [service, folder, session]
  )
  useEffect(() => {
    if (
      selected ||
      filing ||
      compose ||
      section ||
      query ||
      filter !== 'all' ||
      !['inbox', 'archive', 'snoozed'].includes(folder)
    )
      return
    return clock.every(60_000, () => source.refresh())
  }, [clock, selected, filing, compose, section, query, filter, folder, source])
  useEffect(() => () => pending.current?.abort(), [session])
  const read = useCallback(
    (cid: string) => {
      if (session.aborted) return
      source.change(rows =>
        rows.map(row =>
          row.cid === cid
            ? {
                ...row,
                unread: false,
                follow_up_at:
                  row.follow_up_at != null && row.follow_up_at * 1000 <= clock.now()
                    ? null
                    : row.follow_up_at,
              }
            : row
        )
      )
      bump(n => n + 1)
    },
    [session, clock, source]
  )
  const changed = (message?: string) => {
    if (session.aborted) return
    setNotice(message ?? null)
    source.refresh()
    bump(n => n + 1)
  }
  const remember = () => {
    origin.current =
      document.activeElement instanceof HTMLElement &&
      root.current?.contains(document.activeElement)
        ? document.activeElement
        : null
  }
  const focus = (selector: string, prior?: HTMLElement | null) => {
    clock.frame(() => {
      const panel = root.current
      if (!panel || session.aborted) return
      if (
        prior &&
        panel.contains(prior) &&
        prior.getClientRects().length &&
        !prior.matches(':disabled')
      ) {
        prior.focus({ preventScroll: true })
        return
      }
      for (const item of panel.querySelectorAll<HTMLElement>(selector)) {
        if (item.getClientRects().length && !item.matches(':disabled')) {
          item.focus()
          return
        }
      }
    })
  }
  const closeSection = useCallback(() => {
    pending.current?.abort()
    setSection(undefined)
    setIntentNotice(null)
    setNotice(null)
  }, [])
  const closeReader = (cid: string) => {
    setSelected(value => (value === cid ? null : value))
    setRestore(cid)
  }
  const closeEditor = () => {
    setIntentNotice(null)
    countDrafts()
    setCompose(null)
    focus(
      '[data-letter-pane="reader"] button, [data-letter-drafts-back], [data-letter-compose]',
      origin.current
    )
    origin.current = null
  }
  const start = (next: Compose) => {
    setIntentNotice(null)
    pending.current?.abort()
    setNotice(null)
    setCompose(next)
  }
  const write = () => {
    remember()
    start('new')
  }
  useEffect(() => {
    if (composeIntent <= 0 || composeIntent <= consumed.current) return
    consumed.current = composeIntent
    const field = root.current?.querySelector<HTMLElement>(
      '[data-letter-composer] textarea, [data-letter-compose-to]'
    )
    if (field || compose) {
      field?.focus()
      if (composeRecipient !== undefined)
        setIntentNotice('Kept your open letter. Its recipients are unchanged.')
      return
    }
    const editor = requestedEditor()
    if (editor) start(editor)
    else setIntentNotice('This profile is unavailable for a new letter.')
  }, [composeIntent, compose, composeRecipient])

  const back = () => {
    // Ask the editor to close through its normal save/confirm path. This
    // includes editing a scheduled letter, which owns a separate composer.
    const close = root.current?.querySelector<HTMLButtonElement>('[data-letter-compose-close]')
    if (close) close.click()
    else if (compose) return
    else if (section) closeSection()
    else if (selected) root.current?.querySelector<HTMLButtonElement>('[data-letter-back]')?.click()
  }
  useMailBack(expanded, Number(!!(selected || section)) + Number(!!compose), back)
  const priorSection = useRef(section)
  useEffect(() => {
    const previous = priorSection.current
    if (previous === section) return
    priorSection.current = section
    if (!section)
      focus('[data-letter-folders], [data-letter-folder="' + previous + '"], [data-letter-search]')
    else if (section !== 'drafts') focus('[data-letter-pane="section"] button')
  }, [section])

  const choose = (next: Folder) => {
    setIntentNotice(null)
    pending.current?.abort()
    setSection(undefined)
    setSelected(null)
    setRestore(null)
    setNotice(null)
    setQuery('')
    setFilter('all')
    pinAction.fail(null)
    if (next === folder) source.refresh()
    setFolder(next)
    root.current?.querySelector('[data-letter-pane="list"]')?.scrollTo(0, 0)
  }
  const show = (next: Section) => {
    setIntentNotice(null)
    pending.current?.abort()
    setNotice(null)
    setSelected(null)
    setRestore(null)
    draftAction.fail(null)
    setSection(next)
  }
  const resume = (id: string, draft: StoredDraft) => {
    remember()
    void draftAction.run(async () => {
      const request = new AbortController()
      pending.current = request
      try {
        const editor = await reopenDraft(context, id, draft, request.signal)
        if (!request.signal.aborted && !session.aborted) start(editor)
      } catch (error) {
        if (!request.signal.aborted && !session.aborted) throw error
      } finally {
        if (pending.current === request) pending.current = null
      }
    })
  }
  const { pin, mute } = service
  const folders = {
    folder,
    active: section,
    revision,
    draftCount: drafts,
    onCompose: write,
    onFolder: choose,
    onDraft: () => show('drafts'),
    onScheduled: service.scheduled ? () => show('scheduled') : undefined,
    onOffline: () => show('offline'),
    onRules: service.rules ? () => show('rules') : undefined,
  }
  const utility = () => {
    if (section === 'drafts')
      return (
        <>
          <FieldError message={draftAction.error} />
          <LetterDrafts
            account={account}
            home={home}
            storage={storage}
            busy={draftAction.busy}
            onChange={countDrafts}
            onResume={resume}
            onClose={closeSection}
          />
        </>
      )
    if (section === 'scheduled' && service.scheduled)
      return (
        <ScheduledLetters
          list={service.scheduled}
          edit={canSchedule ? service.schedule : undefined}
          remove={service.cancelScheduled}
          account={account}
          home={home}
          storage={storage}
          close={() => {
            closeSection()
            changed()
          }}
        />
      )
    if (section === 'offline')
      return (
        <Surface
          tone="plain"
          gap="md"
          pad="sm"
          place="min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain"
        >
          <OfflineLetters onClose={closeSection} />
        </Surface>
      )
    if (section === 'rules' && service.rules)
      return <LetterRules source={service.rules} close={closeSection} />
  }
  return (
    <Stack
      ref={root}
      gap="none"
      place="min-h-0 min-w-0 flex-1"
      look="wrap-anywhere"
      data-hosted-mail={expanded ? 'expanded' : 'embedded'}
      onKeyDown={e => {
        if (
          e.nativeEvent.isComposing ||
          e.defaultPrevented ||
          e.ctrlKey ||
          e.altKey ||
          e.metaKey ||
          e.shiftKey ||
          !(e.target instanceof HTMLElement) ||
          !e.currentTarget.contains(e.target) ||
          compose ||
          e.target.closest('[role="dialog"],[role="menu"],[role="listbox"],[data-letter-composer]')
        )
          return
        if (e.key === 'Escape' && (section || selected)) {
          e.preventDefault()
          e.stopPropagation()
          back()
          return
        }
        if (section || e.target.closest('input,textarea,select,[contenteditable],[role="textbox"]'))
          return
        if (e.key === 'c') {
          e.preventDefault()
          e.stopPropagation()
          if (!e.repeat) write()
        }
      }}
    >
      {intentNotice && (
        <Surface
          pad="xs"
          role="status"
          radius="none"
          tone="secondary"
          text="sm"
          look="wrap-anywhere"
        >
          {intentNotice}
        </Surface>
      )}
      <MailPanes
        expanded={expanded}
        rail={<MailFolders {...folders} />}
        compact={<MailFolders {...folders} compact />}
        toolbar={
          <MailToolbar
            folder={folder}
            query={query}
            onQuery={setQuery}
            filter={filter}
            onFilter={setFilter}
            onRefresh={() => {
              changed()
              reload(n => n + 1)
            }}
            onClose={onClose}
          />
        }
        list={
          <>
            {notice && (
              <Surface pad="sm" radius="md" role="status" tone="secondary" text="sm">
                {notice}
              </Surface>
            )}
            <FieldError message={pinAction.error} />
            <Loaded
              load={list}
              what="letters"
              empty={
                <LetterList
                  rows={[]}
                  restoreFocus={restore}
                  onOpen={setSelected}
                  empty={FOLDERS[folder].empty}
                />
              }
            >
              {pages => {
                const rows = filterRows(pages.items.map(rowFromSummary), query, filter)
                return (
                  <Inset pad={rows.length ? 'sm' : 'none'} inset="chip" gap="xs">
                    <ThreadActions
                      scope={JSON.stringify([folder, query, filter, section, !!compose])}
                      folder={folder}
                      items={rows}
                      onBusy={setFiling}
                      actions={{
                        read: service.markRead,
                        archive: service.archive,
                        restore: service.restore,
                        trash: service.trash,
                        pin: pin && (cid => pin(cid, true)),
                        unpin: pin && (cid => pin(cid, false)),
                        mute: mute && (cid => mute(cid, true)),
                        unmute: mute && (cid => mute(cid, false)),
                      }}
                      changed={(op, cids) => {
                        if (session.aborted || !cids.length) return
                        const moved = op === 'archive' || op === 'trash' || op === 'restore'
                        // Sent remains a view across folders. In a physical folder
                        // drop successful moves before restoring the reader's focus.
                        if (moved && folder !== 'sent') {
                          const done = new Set(cids)
                          source.change(items => items.filter(item => !done.has(item.cid)))
                        }
                        if (selected && cids.includes(selected)) {
                          if (moved) closeReader(selected)
                          else reload(n => n + 1)
                        }
                        changed()
                      }}
                    >
                      {tools => (
                        <LetterList
                          tools={tools}
                          rows={rows}
                          selected={selected}
                          restoreFocus={restore}
                          onOpen={cid => {
                            setNotice(null)
                            setRestore(null)
                            if (cid === selected)
                              focus('[data-letter-pane="reader"] h2, [data-letter-back]')
                            setSelected(cid)
                          }}
                          onPin={
                            pin && folder !== 'trash' && folder !== 'requests'
                              ? (cid, value) =>
                                  void pinAction.run(async () => {
                                    await pin(cid, value)
                                    changed()
                                    if (selected === cid) reload(n => n + 1)
                                  })
                              : undefined
                          }
                          empty={
                            pages.more
                              ? 'No matches in the loaded letters. Load older letters to search more.'
                              : 'No letters match this search or filter.'
                          }
                        />
                      )}
                    </ThreadActions>
                    <More pages={pages} label="Load older letters" />
                  </Inset>
                )
              }}
            </Loaded>
          </>
        }
        reader={
          selected && (
            <MailReader
              key={selected}
              service={service}
              cid={selected}
              folder={folder}
              read={read}
              changed={changed}
              refresh={refreshReader}
              back={() => closeReader(selected)}
              reply={(node, mode, snapshot) => {
                remember()
                start({ cid: selected, node, mode, snapshot })
              }}
            />
          )
        }
        section={utility()}
        editor={
          compose && (
            <MailEditor
              {...context}
              compose={compose}
              close={closeEditor}
              delivered={message => {
                if (session.aborted) return
                setSection(undefined)
                setSelected(null)
                setRestore(null)
                changed(message)
              }}
            />
          )
        }
      />
    </Stack>
  )
}

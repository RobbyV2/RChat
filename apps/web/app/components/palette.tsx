'use client'

import { ActionFeedback } from './action_feedback'
import { micGate } from '../lib/mic_gate'
import { Covered } from './covered'
import { Name, useNameLabels } from './name'
import { accountLabel, notAName } from '../lib/names'
import { client } from '../lib/client/client'
import { AccountProvider, useAccount } from '../lib/client/react'

import {
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type KeyboardEvent,
} from 'react'
import { ArrowLeft, Command, CornerDownLeft, Search } from 'lucide-react'
import { fuzzyParts } from '../lib/fuzzy'
import type { HereFocus } from '../lib/here_request'
import { useHome } from '../lib/home_store'
import { loadSignInChoices } from '../lib/sso_actions'
import { registerAppActions } from '../lib/actions'
import { paletteCtx } from '../lib/actions/ctx'
import { revealMasked } from '../lib/actions/masked'
import { actionsVersion, subscribeActions } from '../lib/actions/registry'
import { useFunCommands } from './fx/fx_shell'
import { useApiDoc } from '../lib/api_console'
import {
  hasMasked,
  paletteShortcut,
  parseQuery,
  prefixesFor,
  registerPalette,
  usePalette,
  type PaletteItem,
} from '../lib/palette'
import { accountPaletteSections, createPaletteChanges } from '../lib/client/palette_accounts'
import { noApi, type ResultCtx } from '../lib/palette_results'
import {
  closePalette,
  closePalettePoll,
  holdEscape,
  openPalette,
  setPaletteText,
  setPaletteView,
  takeEscape,
  togglePalette,
  usePaletteUi,
  type PaletteView,
} from '../lib/palette_store'
import type { AccountSession } from '../lib/client/session'
import { useIndexStatus } from '../lib/palette_sync'
import { shortcutLabel } from '../lib/shortcuts'
import { useKeyAction } from './app_keys'
import { useMask, useStore } from '../lib/store'
import { ApiConsoleFor } from './api_console'
import { useMedia } from './context_menu'
import { CreatePollDialog } from './poll_dialog'
import dynamic from 'next/dynamic'
import { Button, Chip, IconButton } from './controls'
import { Inset, Row, Surface } from './layout'
import { Masked, MaskedText, Sheet } from './ui'
import { layerAbove } from '../lib/layer_focus'
import { resultIndex } from '../lib/choice_keys'
import { useToggleKeys } from './choice_keys'

const SHEET = '(max-width: 767px)'
const PaletteLinks = dynamic(() => import('./palette_links').then(module => module.PaletteLinks))
const PaletteHere = dynamic(() => import('./palette_here').then(module => module.PaletteHere))

// Usage is not counted for one-off rows (messages, saved requests).
const counted = (id: string) => !id.startsWith('message_') && !id.startsWith('apihistory_')

export function PaletteHost() {
  const acct = useAccount()
  const actor = usePaletteUi(s => s.actor) ?? acct
  const open = usePaletteUi(s => s.open)
  const poll = usePaletteUi(s => s.poll)

  useEffect(() => {
    registerAppActions()
    registerPalette(account => openPalette('', account))
    return () => {
      registerPalette(null)
    }
  }, [])

  // A question or a consent prompt on screen keeps these keys from the palette and the switcher.
  const asking = () =>
    client.live().some(account => {
      const state = account.store.getState()
      return (
        !!state.confirm ||
        !!account.viewing.useViewing.getState().prompt ||
        state.activeDialog?.kind === 'app_preview'
      )
    })
  useKeyAction('palette', () => {
    if (asking()) return false
    togglePalette(acct)
  })
  useKeyAction('accounts', () => {
    if (asking()) return false
    closePalette()
    const state = acct.store.getState()
    if (state.activeDialog?.kind === 'account_switcher') state.closeDialog()
    else state.openDialog({ kind: 'account_switcher' })
  })

  return (
    <>
      {open && (
        <AccountProvider key={actor.renderKey} session={actor}>
          <Palette />
        </AccountProvider>
      )}
      {poll && (
        <AccountProvider key={`poll-${poll.key}`} session={poll.actor}>
          <CreatePollDialog target={poll.target} onClose={() => closePalettePoll(poll)} />
        </AccountProvider>
      )}
    </>
  )
}

// The key that opens the palette as it is bound now, or null while it has none.
export const usePaletteKey = (): string | null =>
  useSyncExternalStore(
    change => micGate.subscribe(change),
    () => paletteShortcut(),
    () => null
  )

// Opens the palette from a header (the only way on touch screens).
// `rail`: the button at the foot of the server rail; otherwise the one in a narrow header.
export function PaletteButton({ rail = false }: { rail?: boolean }) {
  const acct = useAccount()
  const open = usePalette(s => s.open)
  const key = usePaletteKey()
  if (!open) return null
  const label = notAName(key ? `Command palette (${key})` : 'Command palette')
  return (
    <IconButton
      icon={Command}
      label="Command palette"
      tooltip={label}
      size={rail ? 'lg' : 'md'}
      data-palette-button
      onClick={() => open(acct)}
      place={rail ? undefined : 'md:hidden'}
    />
  )
}

function Title({ item, hits }: { item: PaletteItem; hits: number[] }) {
  const mask = useMask(item.own)
  const masked = item.name === true && mask(item.title) !== item.title
  const parts = hits.length && !masked ? fuzzyParts(item.title, hits) : null
  return (
    <Covered
      what="title"
      on={!!item.name}
      look={item.danger ? 'truncate text-sm text-error' : 'truncate text-sm text-on-surface'}
    >
      {item.originalTitle ? (
        <MaskedText key={item.originalTitle} text={item.originalTitle} shown={item.title} />
      ) : parts ? (
        parts.map((p, i) =>
          p.hit ? (
            <mark key={i} className="bg-transparent font-semibold text-primary">
              {p.text}
            </mark>
          ) : (
            <span key={i}>{p.text}</span>
          )
        )
      ) : masked ? (
        <Masked text={item.title} />
      ) : (
        item.title
      )}
    </Covered>
  )
}

const optionLook = (active: boolean) =>
  `app-target min-h-11 ${active ? 'bg-secondary-container text-on-secondary-container' : ''}` as const

function ResultRow({
  id,
  item,
  hits,
  active,
  onPick,
  onHover,
}: {
  id: string
  item: PaletteItem
  hits: number[]
  active: boolean
  onPick: () => void
  onHover: () => void
}) {
  const Icon = item.icon ?? Command
  return (
    <Surface
      id={id}
      role="option"
      aria-selected={active}
      data-palette-item={item.id}
      onClick={onPick}
      onMouseMove={onHover}
      row
      pad="md"
      inset="chip"
      gap="md"
      tone="plain"
      radius="lg"
      look={optionLook(active)}
    >
      <Icon
        size={16}
        className={`shrink-0 ${item.danger ? 'text-error' : 'text-on-surface-variant'}`}
      />
      <span className="flex min-w-0 flex-1 flex-col">
        <Title item={item} hits={hits} />
        {item.subtitle && (
          <Covered
            what="title"
            on={!!item.subtitleName}
            look="truncate text-xs text-on-surface-variant"
          >
            {item.originalSubtitle ? (
              <MaskedText
                key={item.originalSubtitle}
                text={item.originalSubtitle}
                shown={item.subtitle}
              />
            ) : item.subtitleName ? (
              <Masked text={item.subtitle} own={item.own} />
            ) : (
              item.subtitle
            )}
          </Covered>
        )}
      </span>
      {item.hint && (
        <Inset
          as="kbd"
          pad="xs"
          inset="chip"
          look="rounded-md edge-outline-variant font-mono text-2xs text-on-surface-variant"
          place="shrink-0"
        >
          {/^Mod|^Shift|^Escape/.test(item.hint) ? shortcutLabel(item.hint) : item.hint}
        </Inset>
      )}
      {item.arg && <span className="shrink-0 text-xs text-on-surface-variant">…</span>}
    </Surface>
  )
}

// Both levels retain focus in the editor. Let native text selection, modifiers
// and composition run before interpreting navigation or submitting a command.
function usePaletteInput(
  text: string,
  count: number | null,
  current: number,
  select: (index: number) => void,
  run: () => void,
  reveal?: (row: HTMLElement | null) => void
) {
  const ref = useRef<HTMLInputElement>(null)
  const listId = useId()
  const optionId = count ? `${listId}-${current}` : undefined
  useEffect(() => ref.current?.focus(), [])
  useEffect(() => {
    if (optionId)
      document.getElementById(optionId)?.scrollIntoView({
        block: 'nearest',
        inline: 'nearest',
        behavior: 'instant',
      })
  }, [optionId, text])

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.defaultPrevented || e.nativeEvent.isComposing || e.metaKey || e.ctrlKey || e.shiftKey)
      return
    if (e.altKey) {
      if (e.key === 'Enter' && reveal && optionId) {
        e.preventDefault()
        reveal(document.getElementById(optionId))
      }
      return
    }
    if (e.key === 'Enter') {
      e.preventDefault()
      run()
      return
    }
    const next = resultIndex(e.key, current, count ?? 0)
    if (next !== null) {
      e.preventDefault()
      select(next)
    }
  }
  const combo =
    count === null
      ? {}
      : {
          role: 'combobox',
          'aria-autocomplete': 'list' as const,
          'aria-expanded': true,
          'aria-controls': listId,
          'aria-activedescendant': optionId,
        }
  return {
    listId,
    field: {
      ...combo,
      ref,
      value: text,
      onKeyDown,
      autoComplete: 'off',
      autoCorrect: 'off',
      spellCheck: false,
      enterKeyHint: 'go' as const,
    },
  }
}

const running = new WeakSet<PaletteView>()

async function runItem(item: PaletteItem, values: string[] = []) {
  const palette = client.palette.store
  const start = palette.getState()
  if (start.feedback?.cancel || running.has(start.view)) return
  running.add(start.view)
  palette.setState({ feedback: null })
  if (!item.action && !item.keepOpen) closePalette()
  try {
    await item.run(values[0], values.slice(1))
  } finally {
    running.delete(start.view)
  }
  const now = palette.getState()
  if (!now.open || now.actor !== start.actor || now.view !== start.view || now.text !== start.text)
    return
  if (now.feedback) palette.setState({ view: { kind: 'list' }, text: '' })
  else if (!item.keepOpen) closePalette()
}

function ArgView({ item, onBack }: { item: PaletteItem; onBack: () => void }) {
  const acct = useAccount()
  const steps = item.steps?.length ? item.steps : [item.arg!]
  const [index, setIndex] = useState(0)
  const [answers, setAnswers] = useState<string[]>([])
  const arg = steps[index]
  const [text, setText] = useState(item.initial?.[0] ?? '')
  const [active, setActive] = useState(0)
  const [error, setError] = useState<string | null>(null)
  const errorId = useId()
  const choices = arg.choices ?? null
  const query = text.trim().toLowerCase()
  const shown = choices?.filter(c => !query || c.label.toLowerCase().includes(query)) ?? []

  const advance = (next: number, values: string[]) => {
    setIndex(next)
    setAnswers(values)
    const choices = steps[next].choices
    const value = values[next]
    setText(value === undefined ? (item.initial?.[next] ?? '') : choices ? '' : value)
    setActive(Math.max(0, choices?.findIndex(c => c.value === value) ?? 0))
    setError(null)
    field.ref.current?.focus()
  }
  const back = () => {
    if (index) advance(index - 1, answers)
    else {
      item.cancel?.(answers)
      onBack()
    }
  }
  useEffect(() => holdEscape(back))
  const finish = (value: string) => {
    if (item.available?.() === false) return onBack()
    const values = [...answers]
    values[index] = value
    if (index + 1 < steps.length) return advance(index + 1, values)
    if (counted(item.id)) acct.palettePrefs.noteUsed(item.id)
    void runItem(item, values)
  }

  const submit = () => {
    if (choices) {
      const c = shown[active]
      if (c) finish(c.value)
      return
    }
    const problem = arg.check?.(text) ?? null
    if (problem) {
      setError(problem)
      return
    }
    finish(text.trim())
  }

  const { field, listId } = usePaletteInput(
    text,
    choices ? shown.length : null,
    active,
    setActive,
    submit
  )

  return (
    <div className="flex min-h-0 flex-auto flex-col">
      <Surface pad="md" inset="bar" tone="plain" radius="none" border="bottom" place="shrink-0">
        <Row gap="sm">
          <IconButton icon={ArrowLeft} label="Back" size="lg" onClick={back} />
          <span className="min-w-0 truncate font-medium">
            <Title item={item} hits={[]} />
          </span>
          {steps.length > 1 && (
            <span role="status" className="text-sm text-on-surface-variant">
              {index + 1} of {steps.length}
            </span>
          )}
        </Row>
      </Surface>
      <Surface pad="lg" inset="bar" gap="md" tone="plain" radius="none">
        <Row gap="sm">
          <input
            {...field}
            onChange={e => {
              setText(e.target.value)
              setError(null)
              setActive(0)
            }}
            placeholder={arg.placeholder}
            aria-label={arg.placeholder}
            aria-invalid={error !== null}
            aria-describedby={error ? errorId : undefined}
            className="app-target min-h-9 min-w-0 flex-1 bg-transparent text-base outline-none placeholder:text-on-surface-variant md:text-sm"
          />
          {!choices && (
            <IconButton
              icon={CornerDownLeft}
              label={index + 1 < steps.length ? 'Next' : 'Run'}
              size="lg"
              onClick={submit}
            />
          )}
        </Row>
        {error && (
          <p id={errorId} role="alert" className="text-xs text-error">
            {error}
          </p>
        )}
      </Surface>
      {choices && !shown.length && (
        <Inset pad="lg">
          <p role="status" className="text-center text-sm text-on-surface-variant">
            {query ? 'No matching choices.' : 'No choices available.'}
          </p>
        </Inset>
      )}
      {choices && (
        <Surface
          id={listId}
          role="listbox"
          aria-label={arg.placeholder}
          pad="sm"
          tone="plain"
          radius="none"
          place="min-h-0 flex-auto overflow-y-auto overscroll-contain"
        >
          {shown.map((c, i) => (
            <Surface
              key={c.value}
              id={`${listId}-${i}`}
              role="option"
              aria-selected={i === active}
              place="shrink-0"
              onClick={() => finish(c.value)}
              onMouseMove={() => i !== active && setActive(i)}
              pad="md"
              inset="sides"
              row
              tone="plain"
              radius="lg"
              text="sm"
              look={optionLook(i === active)}
            >
              {c.label}
            </Surface>
          ))}
        </Surface>
      )}
    </div>
  )
}

function useResults(text: string, focused: HereFocus | null) {
  const acct = useAccount()
  const viewing = acct.viewing.useViewing(s => s.revision)
  const s = useStore()
  const usage = usePaletteUi(x => x.prefs.used)
  const mask = useMask()
  const ops = useApiDoc(x => x.ops)
  const history = useApiDoc(x => x.history.items)
  const recents = useHome(x => x.prefs.recents)
  const indexTick = useIndexStatus(x => x.docs + x.bytes)
  const actions = useSyncExternalStore(subscribeActions, actionsVersion, actionsVersion)
  const changes = useMemo(() => createPaletteChanges(acct), [acct])
  const owners = useSyncExternalStore(changes.subscribe, changes.getSnapshot, changes.getSnapshot)
  return useMemo(() => {
    const ctx: ResultCtx = {
      usage,
      now: acct.time.now(),
      index: acct.indexer.paletteIndex(),
      visible: d => acct.indexer.docVisible(s, d),
      ops,
      history,
      recents,
      mask,
    }
    void viewing
    void indexTick
    void actions
    void owners
    return accountPaletteSections(acct, text, ctx, focused)
  }, [
    acct,
    s,
    text,
    focused,
    usage,
    mask,
    ops,
    history,
    recents,
    indexTick,
    actions,
    viewing,
    owners,
  ])
}

function ListView({ focused }: { focused: HereFocus | null }) {
  const acct = useAccount()
  const fun = useFunCommands()

  const text = usePaletteUi(s => s.text)
  const indexMode = useIndexStatus(s => s.mode)
  const apiLoading = useApiDoc(s => s.loading)
  const apiError = useApiDoc(s => s.error)
  const sections = useResults(text, focused)
  const options = useMemo(
    () =>
      sections.flatMap(section =>
        section.items.map(({ item }) => ({
          item,
          key: JSON.stringify([
            section.owner?.account.renderKey,
            section.owner?.local,
            section.label,
            item.id,
          ]),
        }))
      ),
    [sections]
  )
  const mask = useMask()
  const say = useNameLabels()
  const [selection, select] = useState<{ text: string; key: string } | null>(null)
  const { mode, q } = parseQuery(text)
  const noConsole = useStore(noApi)
  const prefixes = prefixesFor(noConsole)
  const filters = useToggleKeys(
    prefixes.map(p => ({ value: p.mode })),
    mode
  )
  const apiMode = mode === 'api' && !noConsole

  useEffect(() => {
    if (apiMode) void acct.apiDoc.loadApiDoc()
  }, [acct, apiMode])

  const current = Math.max(
    0,
    selection?.text === text ? options.findIndex(o => o.key === selection.key) : 0
  )
  const setActive = (i: number) => select({ text, key: options[i].key })

  const ownerOf = (item: PaletteItem) =>
    sections.find(s => s.items.some(row => row.item === item))?.owner?.account ?? acct

  const pick = (item: PaletteItem | undefined) => {
    if (!item || item.available?.() === false) return
    if (item.arg) {
      setPaletteView({ kind: 'arg', item })
      return
    }
    if (counted(item.id)) ownerOf(item).palettePrefs.noteUsed(item.id)
    void runItem(item)
  }

  const { field, listId } = usePaletteInput(
    text,
    options.length,
    current,
    setActive,
    () => {
      if (fun?.enter(paletteCtx(acct.store.getState(), acct), text)) closePalette()
      else pick(options[current]?.item)
    },
    row => {
      const item = options[current]?.item
      if (item && item.available?.() !== false) revealMasked(row, ownerOf(item))
    }
  )

  const setMode = (prefix: string) => {
    setPaletteText(prefix + q)
    field.ref.current?.focus()
  }

  let n = 0
  return (
    <div className="flex min-h-0 flex-auto flex-col">
      <Inset pad="lg" inset="sides" border="bottom" place="shrink-0">
        <Row gap="md">
          <Search size={18} aria-hidden className="shrink-0 text-on-surface-variant" />
          <input
            {...field}
            onChange={e => setPaletteText(e.target.value)}
            aria-label="Search or run a command"
            placeholder="Search, or type > for commands"
            data-palette-input
            className="app-target h-14 min-w-0 flex-1 bg-transparent text-base outline-none placeholder:text-on-surface-variant"
          />
        </Row>
      </Inset>
      <Inset
        {...filters.group}
        aria-label="Narrow the search"
        pad="md"
        inset="bar"
        border="bottom"
        place="shrink-0 overflow-x-auto overscroll-contain"
      >
        <Row gap="xs" wrap>
          {prefixes.map((p, index) => {
            const on = mode === p.mode
            return (
              <Chip
                key={p.prefix}
                {...filters.item(index)}
                on={on}
                title={notAName(`${p.label} (${p.prefix})`)}
                onClick={() => setMode(on ? '' : p.prefix)}
                place="shrink-0"
              >
                <span className="font-mono font-semibold">{p.prefix}</span> {p.label}
              </Chip>
            )
          })}
        </Row>
      </Inset>
      <Inset pad="sm" place="min-h-0 flex-auto overflow-y-auto overscroll-contain">
        <div id={listId} role="listbox" aria-label="Results" aria-busy={apiMode && apiLoading}>
          {sections.map((sec, ix) => (
            <div
              key={JSON.stringify([
                sec.owner?.account.renderKey,
                sec.owner?.local,
                sec.group,
                sec.label,
              ])}
              role="group"
              aria-label={
                sec.owner ? say(accountLabel(sec.owner.label)) + ' · ' + sec.label : sec.label
              }
              data-palette-owner={sec.owner?.account.renderKey}
              data-palette-identity={sec.owner?.local}
            >
              <Surface pad="md" inset="bar" gap="sm" tone="plain" radius="none">
                {sec.owner &&
                  (sections[ix - 1]?.owner?.account !== sec.owner.account ||
                    sections[ix - 1]?.owner?.local !== sec.owner.local) && (
                    <Name as="h3" of={accountLabel(sec.owner.label)} look="text-sm font-semibold" />
                  )}
                <p className="text-2xs font-medium tracking-wide text-on-surface-variant uppercase">
                  {sec.label}
                </p>
              </Surface>
              {sec.items.map(({ item, hits }) => {
                const i = n++
                return (
                  <ResultRow
                    key={`${sec.group}:${sec.label}:${item.id}`}
                    id={`${listId}-${i}`}
                    item={item}
                    hits={hits}
                    active={i === current}
                    onPick={() => pick(item)}
                    onHover={() => i !== current && setActive(i)}
                  />
                )
              })}
            </div>
          ))}
        </div>
        {apiMode && apiLoading && (
          <Surface pad="lg" tone="plain" radius="none">
            <p role="status" className="text-sm text-on-surface-variant">
              Loading the API…
            </p>
          </Surface>
        )}
        {apiMode && apiError && (
          <Surface pad="lg" tone="plain" radius="none">
            <Row gap="sm">
              <span role="alert" className="text-sm text-on-surface-variant">
                {apiError}
              </span>
              <Button onClick={() => void acct.apiDoc.loadApiDoc(true)}>Try again</Button>
            </Row>
          </Surface>
        )}
        {!options.length && !(apiMode && (apiLoading || apiError)) && (
          <Surface pad="xl" tone="plain" radius="none">
            <p role="status" className="text-center text-sm text-on-surface-variant">
              {q ? 'Nothing matches.' : 'Nothing here yet.'}
            </p>
          </Surface>
        )}
        {mode === 'all' && q.length > 1 && indexMode === 'off' && (
          <Surface pad="md" inset="bar" tone="plain" radius="none">
            <p className="text-xs text-on-surface-variant">
              Turn on the index under Settings, Command palette, to search messages here.
            </p>
          </Surface>
        )}
      </Inset>
      <Surface
        pad="lg"
        inset="bar"
        tone="plain"
        radius="none"
        border="top"
        place="hidden shrink-0 md:flex"
      >
        <p className="text-2xs text-on-surface-variant">
          <Row as="span" gap="lg" wrap>
            <span>↑↓ Move</span>
            <span>Enter Run</span>
            <span>Esc Close</span>
            {hasMasked(options[current]?.item, mask) && <span>Alt+Enter Show masked text</span>}
            <span className="ml-auto">? Help</span>
          </Row>
        </p>
      </Surface>
    </div>
  )
}

const listsFor = new WeakMap<object, string>()

// Friend, request and block lists load lazily; the palette's commands for them need them once.
const loadLists = (acct: AccountSession) => {
  const s = acct.store.getState()
  const mark = acct.lifetime.sessionMark()
  if (!s.me || s.guest || listsFor.get(mark) === s.me.username) return
  listsFor.set(mark, s.me.username)
  if (!s.friends.list.length && !s.friends.loading) void s.loadFriends('', true)
  if (!s.incomingRequests.list.length && !s.incomingRequests.loading)
    void s.loadFriendRequests(true, true)
  if (!s.blockList.list.length && !s.blockList.loading) void s.loadBlockList('', true)
}

function Palette() {
  const acct = useAccount()
  const [opener] = useState(() => (typeof document === 'undefined' ? null : document.activeElement))
  const [focused] = useState<HereFocus | null>(() => {
    if (acct !== client.shown()) return null
    const row = opener?.closest<HTMLElement>('[data-row][data-mid]')
    const id = row?.dataset.event || row?.dataset.mid
    return id ? { id, list: row?.closest('[data-thread-panel]') ? 'thread' : 'main' } : null
  })
  const stored = usePaletteUi(s => s.view)
  const feedback = usePaletteUi(s => s.feedback)
  acct.viewing.useViewing(s => s.revision)
  useSyncExternalStore(subscribeActions, actionsVersion, actionsVersion)
  const revoked = stored.kind === 'arg' && stored.item.available?.() === false
  useEffect(() => {
    if (revoked) setPaletteView({ kind: 'list' })
  }, [revoked])
  const noConsole = useStore(noApi)
  // Guests never get the API console, whatever asked for it.
  const view =
    revoked || (stored.kind === 'api' && noConsole) ? ({ kind: 'list' } as const) : stored
  useEffect(() => loadLists(acct), [acct])
  useEffect(() => loadSignInChoices(acct), [acct])
  const sheet = useMedia(SHEET)
  const box = useRef<HTMLDivElement>(null)

  // An Escape can back out of a palette view without dismissing the palette.
  useEffect(() => {
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (
        e.key !== 'Escape' ||
        e.isComposing ||
        e.defaultPrevented ||
        !box.current ||
        layerAbove(box.current)
      )
        return
      e.preventDefault()
      e.stopImmediatePropagation()
      if (takeEscape()) return
      if (usePaletteUi.getState().view.kind !== 'list') setPaletteView({ kind: 'list' })
      else closePalette()
    }
    window.addEventListener('keydown', onKey, true)
    return () => window.removeEventListener('keydown', onKey, true)
  }, [])

  const body =
    view.kind === 'api' ? (
      <ApiConsoleFor
        key={`${view.op}`}
        opId={view.op}
        initial={view.values}
        onBack={() => setPaletteView({ kind: 'list' })}
      />
    ) : view.kind === 'here' ? (
      <PaletteHere key={view.request.key} request={view.request} />
    ) : view.kind === 'links' ? (
      <PaletteLinks draft={view.draft} />
    ) : view.kind === 'arg' ? (
      <ArgView item={view.item} onBack={() => setPaletteView({ kind: 'list' })} />
    ) : (
      <ListView focused={focused} />
    )
  return (
    <Sheet
      sheet={sheet}
      float={{ place: view.kind === 'api' ? 'palette-full' : 'palette' }}
      layer="palette"
      motion="palette"
      height="tall"
      surface="low"
      aria-label="Command palette"
      onClose={() => {
        if (view.kind === 'arg') view.item.cancel?.([])
        closePalette()
      }}
      ref={box}
      data-palette=""
    >
      {feedback && (
        <Inset pad="md">
          <ActionFeedback
            feedback={feedback}
            inline
            dismiss={() => client.palette.store.setState({ feedback: null })}
          />
        </Inset>
      )}
      {body}
    </Sheet>
  )
}

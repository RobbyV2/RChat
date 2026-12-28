'use client'

import { UnsavedBar, UnsavedProvider, unsavedEdits } from './unsaved'
import { Covered } from './covered'
import {
  Fragment,
  createContext,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type RefObject,
  type ReactNode,
} from 'react'
import { ArrowLeft, ChevronDown, ChevronUp, Search, X, type LucideIcon } from 'lucide-react'
import {
  currentEntry,
  focusesSearch,
  keptSections,
  navKey,
  navRuns,
  openSection,
  pageEscape,
  rowAnchor,
  shownSection,
} from '../lib/settings_page'
import { settingsResults, type SearchHit, type SearchRow } from '../lib/settings_search'
import { ROW_INSET } from '../lib/layout'
import { layerAbove } from '../lib/layer_focus'
import { visibleControl as shows } from '../lib/focusable'
import type { EscapeLayer } from '../lib/escape_layers'
import { playsOn } from '../lib/motion/play'
import { useSlotPlays } from '../lib/motion/use_motion'
import { Button, IconButton, ListRow, Select } from './controls'
import { Row, Stack, Surface, Inset } from './layout'
import { Dialog } from './ui'
import { SettingsSectionVisible } from './settings_section_visible'
import { time } from '../lib/platform/time'
import { notAName, type Label, unnamed } from '../lib/names'

export interface PageSection {
  id: string
  label: string
  icon: LucideIcon
  badge?: ReactNode
  // The heading the section sits under in the nav.
  group?: string
  // What search finds in this section.
  rows?: SearchRow[]
  // Lists the rows under the section in the nav of wide screens while it shows.
  outline?: boolean
  render: () => ReactNode
}

// Shortcuts in a section use the same filtered destinations and unsaved-change
// check as the navigation list. Never fall back to another section on a miss.
const Navigation = createContext<{
  sections: PageSection[]
  jump: (section: string, row?: string) => void
  guard: (leave: () => void) => void
} | null>(null)

export function useSettingsLink(section: string, row?: string) {
  const page = useContext(Navigation)
  const target = page?.sections.find(s => s.id === section)
  if (!page || !target || (row && !target.rows?.some(r => r.id === row))) return null
  return () => page.jump(section, row)
}

export function useSettingsGuard() {
  return useContext(Navigation)?.guard ?? ((leave: () => void) => leave())
}

// The dialog that holds `el`.
const modalOf = (el: HTMLElement | null) => el?.closest<HTMLElement>('[aria-modal="true"]') ?? null

// Reserve 16rem for navigation and at least 28rem for the form. A viewport
// media query misses both the dialog insets and changes to RChat's text zoom.
export const settingsPanesFit = (width: number, rem: number) => rem > 0 && width >= 44 * rem

function useSettingsWidth(root: RefObject<HTMLDivElement | null>) {
  const scale = useRef<HTMLSpanElement>(null)
  const [wide, setWide] = useState(true)
  useLayoutEffect(() => {
    const panel = root.current
    const unit = scale.current
    if (!panel || !unit) return
    const measure = () => {
      const width = panel.getBoundingClientRect().width
      if (width) setWide(settingsPanesFit(width, unit.getBoundingClientRect().width))
    }
    measure()
    if (typeof ResizeObserver === 'undefined') {
      window.addEventListener('resize', measure)
      return () => window.removeEventListener('resize', measure)
    }
    const observer = new ResizeObserver(measure)
    observer.observe(panel)
    observer.observe(unit)
    return () => observer.disconnect()
  }, [root])
  return { scale, wide }
}

// A row of a section: search results and deep links scroll to it and flash it.
export function PageRow({
  id,
  children,
  className = '',
}: {
  id: string
  children: ReactNode
  className?: string
}) {
  return (
    <div
      id={rowAnchor(id)}
      data-setting-row
      tabIndex={-1}
      className={`min-w-0 scroll-mt-4 rounded-xl data-[flash]:bg-secondary-container/50 focus-visible:outline-2 focus-visible:outline-primary ${className}`}
    >
      {children}
    </div>
  )
}

// A titled group of rows in a section: its heading and the rows of `body`. `key` tells groups
// apart when the label changes (a count in it).
export interface PageGroupOf {
  label: string
  body: ReactNode
  key?: string
}

export function PageHeading({ children }: { children: ReactNode }) {
  return (
    <Inset pad={ROW_INSET.pad} inset="sides">
      <h2 className="text-sm font-medium wrap-anywhere text-on-surface">{children}</h2>
    </Inset>
  )
}

function PageGroup({ label, body }: Omit<PageGroupOf, 'key'>) {
  return (
    <section aria-label={label}>
      <Stack gap="sm">
        <PageHeading>{label}</PageHeading>
        <Stack gap="2xs">{body}</Stack>
      </Stack>
    </section>
  )
}

// The titled groups of a section, one under the other with the space between groups. A falsy
// entry is a group that is not shown.
export function PageGroups({
  groups,
}: {
  groups: readonly (PageGroupOf | false | null | undefined)[]
}) {
  const shown = groups.filter(g => !!g)
  if (shown.length === 0) return null
  return (
    <Stack gap="xl">
      {shown.map(g => (
        <PageGroup key={g.key ?? g.label} label={g.label} body={g.body} />
      ))}
    </Stack>
  )
}

// Only the visible screen owns the field and the active option. Keep focus in the
// field while moving through matches, including after clearing with the pointer.
export function SettingsSearch({
  sections,
  query,
  setQuery,
  onPick,
  field,
}: {
  sections: PageSection[]
  query: string
  setQuery: (q: string) => void
  onPick: (hit: SearchHit) => void
  field: RefObject<HTMLInputElement | null>
}) {
  const listId = useId()
  const hintId = useId()
  const [option, setOption] = useState<Pick<SearchRow, 'section' | 'id'> | null>(null)
  const { hits, count } = useMemo(() => settingsResults(sections, query), [sections, query])
  const active = Math.max(
    0,
    hits.findIndex(
      ({ row }) => option !== null && row.section === option.section && row.id === option.id
    )
  )
  const open = query.trim() !== ''
  const listed = open && hits.length > 0
  const chosen = useRef<HTMLButtonElement>(null)
  const update = (q: string) => {
    setOption(null)
    setQuery(q)
  }
  const clear = () => {
    update('')
    field.current?.focus({ preventScroll: true })
  }
  useLayoutEffect(() => {
    chosen.current?.scrollIntoView({ block: 'nearest', behavior: 'instant' })
  }, [query, active])
  return (
    <Stack gap="none" place={open ? 'min-h-0 flex-1' : 'shrink-0'}>
      <Inset pad="md" place="shrink-0">
        <Surface
          pad="md"
          inset="sides"
          gap="sm"
          row
          tone="plain"
          radius="lg"
          look="edge-outline focus-within:edge-primary"
        >
          <Search size={16} aria-hidden className="shrink-0 text-on-surface-variant" />
          <input
            ref={field}
            type="search"
            role="combobox"
            aria-autocomplete="list"
            aria-controls={listed ? listId : undefined}
            aria-expanded={listed}
            aria-describedby={hintId}
            aria-activedescendant={hits[active] ? `${listId}-${active}` : undefined}
            aria-keyshortcuts="/"
            autoComplete="off"
            enterKeyHint="go"
            value={query}
            onChange={e => update(e.target.value)}
            onKeyDown={e => {
              if (
                e.nativeEvent.isComposing ||
                e.defaultPrevented ||
                e.metaKey ||
                e.ctrlKey ||
                e.altKey ||
                e.shiftKey ||
                !hits.length
              )
                return
              if (e.key === 'Enter') {
                e.preventDefault()
                onPick(hits[active])
                return
              }
              // Home and End still edit the query until the user enters the list.
              if (!option && (e.key === 'Home' || e.key === 'End')) return
              const next = navKey(e.key, active, hits.length)
              if (next === null) return
              e.preventDefault()
              const { section, id } = hits[next].row
              setOption({ section, id })
            }}
            placeholder="Search settings"
            aria-label="Search settings"
            className="app-target h-11 min-w-0 flex-1 bg-transparent text-base outline-none placeholder:text-on-surface-variant md:h-9 md:text-sm [&::-webkit-search-cancel-button]:hidden"
          />
          {query !== '' ? (
            <IconButton icon={X} label="Clear search" size="sm" data-icon-only onClick={clear} />
          ) : (
            <kbd aria-hidden className="hidden text-xs text-on-surface-variant md:block">
              /
            </kbd>
          )}
        </Surface>
      </Inset>
      <span id={hintId} className="sr-only">
        Use the arrow keys to browse results and Enter to open a setting. Escape clears the search.
      </span>
      <div role="status" aria-atomic="true" className="shrink-0">
        {open && (
          <Inset pad="lg" inset="bar">
            <p className="text-xs text-on-surface-variant tabular-nums">
              {count === 0
                ? 'No settings found'
                : count === 1
                  ? '1 result'
                  : count > hits.length
                    ? `First ${hits.length} of ${count} results`
                    : `${count} results`}
            </p>
          </Inset>
        )}
      </div>
      {open && !listed && (
        <Inset pad="lg" gap="md" safe place="min-h-0 flex-1 overflow-y-auto">
          <p className="text-sm text-on-surface-variant">
            Try a shorter search or browse the sections available here.
          </p>
          <Button variant="tonal" onClick={clear} place="self-start">
            Try another search
          </Button>
        </Inset>
      )}
      {listed && (
        <Inset
          id={listId}
          role="listbox"
          aria-label="Search results"
          gap="2xs"
          pad="sm"
          safe
          place="min-h-0 flex-1 overflow-y-auto overscroll-contain"
        >
          {hits.map((hit, index) => (
            <ListRow
              key={`${hit.row.section}/${hit.row.id}`}
              id={`${listId}-${index}`}
              role="option"
              tabIndex={-1}
              aria-selected={index === active}
              ref={index === active ? chosen : undefined}
              wrap
              onMouseDown={e => e.preventDefault()}
              onClick={() => onPick(hit)}
              label={hit.row.label}
              description={hit.trail.slice(0, -1).join(' › ')}
            />
          ))}
        </Inset>
      )}
    </Stack>
  )
}

// A large dialog of settings over the app: sections on the left and one section's content on
// wide screens; on narrow ones the screen fills with the list of sections, then a section as its
// own screen.
export function SettingsPage({
  title,
  sections,
  active: asked,
  onSection,
  onClose,
  onBack,
  heading,
  headingName = false,
  row = null,
  summary,
  header,
  actor,
  lead,
  closeTitle = unnamed('Close'),
  layer = 'page',
  top = false,
  search = true,
}: {
  title: string
  sections: PageSection[]
  // The open section; null shows the list on narrow screens and the first section on wide ones.
  active: string | null
  onSection: (id: string | null, row?: string) => void
  onClose: () => void
  // Where the back arrow of a narrow section screen goes; the list of sections when left out.
  onBack?: () => void
  // The name of what the section shows, when it is one item of it.
  heading?: string
  // Whether `heading` is a username or a server name.
  headingName?: boolean
  // The row to scroll to and flash.
  row?: string | null
  // Shown above the list of sections on narrow screens.
  summary?: ReactNode
  // Shown above the list of sections on every screen, in place of the title on wide ones.
  header?: ReactNode
  // Who the page acts as, beside the section's name.
  actor?: ReactNode
  // Shown above every section's content.
  lead?: ReactNode
  closeTitle?: Label
  layer?: EscapeLayer
  top?: boolean
  search?: boolean
}) {
  const root = useRef<HTMLDivElement>(null)
  const back = useRef<HTMLButtonElement>(null)
  const content = useRef<HTMLDivElement>(null)
  // The edits the page's forms hold: no way out of the page or its section leaves them unsaved.
  const [edits] = useState(unsavedEdits)
  const close = () => edits.guard(onClose)
  const field = useRef<HTMLInputElement>(null)
  const focusJump = useRef(false)
  const [query, setQuery] = useState('')
  const [searching, setSearching] = useState(false)
  const [folded, setFolded] = useState<string | null>(null)
  // Counts jumps to a row, so asking for the row already shown scrolls to it and flashes again.
  const [jumps, setJumps] = useState(0)
  const moves = useSlotPlays('route')
  const active = openSection(sections, asked)
  const shown = shownSection(sections, active)
  const section = sections.find(s => s.id === shown) ?? null
  const { scale, wide } = useSettingsWidth(root)
  const [visited, setVisited] = useState<readonly string[]>([])
  const kept = keptSections(visited, shown)
  if (kept !== visited) setVisited(kept)
  // The last section open, for focus to go back to its entry in the list.
  const left = useRef<string | null>(null)
  useEffect(() => {
    if (active !== null) left.current = active
  })
  const single = sections.length === 1
  const screen = active === null ? 'list' : 'section'
  const inNav = wide || screen === 'list'
  const resultsOpen = search && query.trim() !== ''
  const fieldOpen = search && (inNav || searching || query !== '')

  // Search and the section outline take the same guarded path. Keep search open if
  // leaving is blocked, so the destination isn't lost while the user saves.
  const go = (id: string, at?: string, focus = false) =>
    edits.guard(() => {
      setQuery('')
      setSearching(false)
      focusJump.current = focus
      if (focus || at !== undefined) setJumps(n => n + 1)
      onSection(id, at)
    })
  const jump = (id: string, at?: string) => go(id, at, true)

  const escape = () => {
    if (pageEscape(query) === 'clear') {
      setQuery('')
      field.current?.focus({ preventScroll: true })
    } else close()
  }

  // Focus moves into the page when it opens, and to the new screen when the one it was on hides:
  // the entry of the section just left or the current one in the nav, else the back arrow.
  useEffect(() => {
    const el = root.current
    const modal = modalOf(el)
    if (!el || !modal || layerAbove(modal)) return
    const at = document.activeElement
    if (at !== modal && modal.contains(at) && shows(at)) return
    const entry = (id: string | null) =>
      id === null ? null : el.querySelector(`nav [data-settings-section="${CSS.escape(id)}"]`)
    const start = [
      entry(left.current),
      el.querySelector('nav [aria-current="page"]'),
      el.querySelector('nav [data-settings-section]'),
      back.current,
    ].find(shows)
    ;(start ?? modal).focus({ preventScroll: true })
  }, [screen, heading, shown, wide])

  useEffect(() => {
    if (!search) return
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing) return
      const on = e.target instanceof HTMLElement ? e.target : document.body
      if (!focusesSearch(e, { tag: on.tagName, editable: on.isContentEditable })) return
      const modal = modalOf(root.current)
      if (!modal || layerAbove(modal)) return
      e.preventDefault()
      if (field.current) field.current.focus()
      else setSearching(true)
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [search])

  useLayoutEffect(() => {
    // A visible search on the phone's section list must not summon the keyboard.
    if (searching && !inNav) field.current?.focus({ preventScroll: true })
  }, [searching, inNav])

  useLayoutEffect(() => {
    if (!row && content.current) content.current.scrollTop = 0
  }, [shown, row])

  useEffect(() => {
    if ((!row && !focusJump.current) || !shown || !currentEntry(shown, { shown, active, wide }))
      return
    // A nested settings dialog can have the same row ids. Search only this section.
    const pane = content.current
    const body = pane?.querySelector<HTMLElement>('[data-section-body]:not([hidden])')
    if (!pane || !body || !shows(body)) return
    const focus = focusJump.current
    focusJump.current = false
    if (!row) {
      body.focus({ preventScroll: true })
      pane.scrollTop = 0
      return
    }
    const selector = `#${CSS.escape(rowAnchor(row))}`
    let waiting: MutationObserver | undefined
    const stopWaiting = () => waiting?.disconnect()
    let clear: (() => void) | undefined
    const reveal = (target: HTMLElement) => {
      if (focus && (!waiting || document.activeElement === body)) {
        target.focus({ preventScroll: true })
      }
      // scrollIntoView also moves the outer dialog, clipping the phone's navigation bar.
      const box = target.getBoundingClientRect()
      const offset = target === body ? 0 : Math.max(0, (pane.clientHeight - box.height) / 2)
      pane.scrollTo({
        top: pane.scrollTop + box.top - pane.getBoundingClientRect().top - offset,
        behavior: root.current?.hasAttribute('data-route-motion') ? 'smooth' : 'instant',
      })
      if (!focus || target === body) return
      target.setAttribute('data-flash', '')
      const cancel = time().after(1600, () => target.removeAttribute('data-flash'))
      clear = () => {
        cancel()
        target.removeAttribute('data-flash')
      }
    }
    // Whole-section results have no individual row. Native and server settings can arrive after the first render.
    const el = body.querySelector(selector)
    if (shows(el)) reveal(el)
    else {
      reveal(body)
      if (typeof MutationObserver !== 'undefined') {
        waiting = new MutationObserver(() => {
          const target = body.querySelector(selector)
          if (!shows(target)) return
          waiting?.disconnect()
          const modal = modalOf(pane)
          if (modal && !layerAbove(modal)) reveal(target)
        })
        waiting.observe(body, { childList: true, subtree: true })
        for (const event of ['pointerdown', 'keydown', 'wheel', 'touchstart'])
          pane.addEventListener(event, stopWaiting, { passive: true })
      }
    }
    return () => {
      stopWaiting()
      for (const event of ['pointerdown', 'keydown', 'wheel', 'touchstart'])
        pane.removeEventListener(event, stopWaiting)
      clear?.()
    }
  }, [row, shown, active, wide, jumps])

  const searchField = fieldOpen && (
    <SettingsSearch
      sections={sections}
      query={query}
      setQuery={setQuery}
      onPick={({ row }) => jump(row.section, row.id)}
      field={field}
    />
  )
  const searchButton = search && (
    <IconButton
      icon={Search}
      label="Search settings"
      size="lg"
      data-icon-only
      pressed={!wide && fieldOpen}
      onClick={() => {
        if (fieldOpen) setQuery('')
        setSearching(!fieldOpen)
      }}
    />
  )
  const closeButton = (
    <IconButton icon={X} label={closeTitle} size="lg" data-icon-only onClick={close} />
  )
  const named = heading !== undefined && !!headingName

  const page = (
    <Dialog
      title={title}
      onClose={close}
      onEscape={escape}
      size="settings"
      chrome="bare"
      layer={layer}
      top={top}
    >
      <div
        ref={root}
        data-settings-page
        data-screen={screen}
        data-route-motion={moves || undefined}
        data-settings-layout={wide ? 'split' : 'single'}
        className={`relative flex min-h-0 min-w-0 flex-1 ${wide ? 'flex-row' : 'flex-col'}`}
      >
        <span ref={scale} aria-hidden className="pointer-events-none invisible absolute h-0 w-4" />
        <div
          className={`min-h-0 min-w-0 flex-col ${wide ? 'flex w-64 flex-none border-r border-outline-variant bg-surface-container-low' : active === null ? 'flex flex-1' : 'hidden'}`}
        >
          <Surface
            pad="sm"
            inset="bar"
            tone="plain"
            radius="none"
            border="bottom"
            place={wide ? 'hidden' : 'shrink-0'}
          >
            <Row gap="2xs">
              {closeButton}
              <span className="min-w-0 flex-1 truncate font-medium">{title}</span>
              {actor}
            </Row>
          </Surface>
          {header === undefined && (
            <Inset pad="lg" inset="bar" place={wide ? 'shrink-0' : 'hidden'}>
              <p className="text-xs font-medium tracking-wide text-on-surface-variant uppercase">
                {title}
              </p>
            </Inset>
          )}
          {inNav && searchField}
          <div
            hidden={inNav && resultsOpen}
            data-settings-scroll="nav"
            className="min-h-0 flex-1 overflow-x-hidden overflow-y-auto overscroll-contain"
          >
            {header !== undefined && (
              <Inset pad="lg" inset="bar">
                {header}
              </Inset>
            )}
            <Inset pad="md" inset="bar" safe>
              <Stack gap="md">
                {!wide && summary}
                <Stack
                  as="nav"
                  gap="lg"
                  look="vt-desktop"
                  aria-label={title}
                  onKeyDown={e => {
                    if (
                      e.defaultPrevented ||
                      e.nativeEvent.isComposing ||
                      e.altKey ||
                      e.metaKey ||
                      e.ctrlKey ||
                      e.shiftKey
                    )
                      return
                    const buttons = [...e.currentTarget.querySelectorAll('button:enabled')].filter(
                      shows
                    )
                    const to = navKey(
                      e.key,
                      buttons.indexOf(document.activeElement as HTMLButtonElement),
                      buttons.length
                    )
                    if (to === null) return
                    e.preventDefault()
                    buttons[to]?.focus()
                  }}
                >
                  {navRuns(sections).map(run => (
                    <Stack key={run.entries[0].id} gap="2xs">
                      {run.heading !== undefined && (
                        <Surface pad="md" inset="bar" tone="plain">
                          <p className="text-xs font-medium tracking-wide text-on-surface-variant uppercase">
                            {run.heading}
                          </p>
                        </Surface>
                      )}
                      {run.entries.map(({ id, label, icon: Icon, badge, rows, outline }) => {
                        const parts = wide && outline && shown === id ? (rows ?? []) : []
                        const open = parts.length > 1 && folded !== id
                        const entry = (
                          <ListRow
                            data-settings-section={id}
                            tone="muted"
                            icon={Icon}
                            label={label}
                            trailing={badge}
                            wrap
                            chevron={!wide}
                            current={currentEntry(id, { shown, active, wide }) && 'page'}
                            onClick={() => go(id)}
                            place="flex-1"
                          />
                        )
                        const fold = notAName(
                          open ? `Hide the parts of ${label}` : `Show the parts of ${label}`
                        )
                        return (
                          <Fragment key={id}>
                            {parts.length > 1 ? (
                              <Row gap="2xs">
                                {entry}
                                <IconButton
                                  icon={open ? ChevronUp : ChevronDown}
                                  label={fold}
                                  data-icon-only
                                  aria-expanded={open}
                                  onClick={() => setFolded(open ? id : null)}
                                />
                              </Row>
                            ) : (
                              entry
                            )}
                            {open && (
                              <Inset pad="lg" inset="sides">
                                <div className="border-l border-outline-variant">
                                  <Surface pad="2xs" gap="3xs" tone="plain">
                                    {parts.map(part => (
                                      <ListRow
                                        key={part.id}
                                        data-settings-part={part.id}
                                        tone="muted"
                                        current={part.id === row}
                                        wrap
                                        label={part.label}
                                        onClick={event => go(id, part.id, event.detail === 0)}
                                      />
                                    ))}
                                  </Surface>
                                </div>
                              </Inset>
                            )}
                          </Fragment>
                        )
                      })}
                    </Stack>
                  ))}
                </Stack>
              </Stack>
            </Inset>
          </div>
        </div>
        <div
          className={`${wide || active !== null ? 'flex' : 'hidden'} min-h-0 min-w-0 flex-1 flex-col`}
        >
          <Surface
            pad="sm"
            inset="bar"
            tone="plain"
            radius="none"
            border="bottom"
            place={wide ? 'hidden' : 'shrink-0'}
          >
            <Row gap="2xs">
              {(onBack || !single) && (
                <IconButton
                  ref={back}
                  icon={ArrowLeft}
                  label="Back"
                  size="lg"
                  data-icon-only
                  onClick={() => edits.guard(onBack ?? (() => onSection(null)))}
                />
              )}
              <Covered what="title" on={named} look="min-w-0 flex-1 truncate font-medium">
                {heading ?? section?.label}
              </Covered>
              {actor}
              {searchButton}
              {closeButton}
            </Row>
          </Surface>
          {!inNav && searchField}
          <Inset
            row
            pad="xl"
            inset="sides"
            gap="md"
            border="bottom"
            look="h-16"
            place={wide ? 'shrink-0' : 'hidden'}
          >
            <Covered
              as="h1"
              what="title"
              on={named}
              look="min-w-0 flex-1 truncate text-xl font-medium"
            >
              {heading ?? section?.label}
            </Covered>
            {actor}
            {closeButton}
          </Inset>
          <div
            ref={content}
            hidden={!inNav && resultsOpen}
            data-settings-scroll="content"
            className="min-h-0 flex-1 overflow-x-hidden overflow-y-auto overscroll-contain"
          >
            <Inset pad="lg" safe>
              <Stack gap="lg" place="mx-auto w-full max-w-3xl">
                {!wide && active && section?.outline && section.rows && section.rows.length > 1 && (
                  <Select
                    label="Jump to a setting"
                    labelShown={false}
                    value=""
                    onChange={e => {
                      if (e.target.value) jump(section.id, e.target.value)
                    }}
                  >
                    <option value="" disabled>
                      Jump to a setting
                    </option>
                    {section.rows.map(part => (
                      <option key={part.id} value={part.id}>
                        {part.label}
                      </option>
                    ))}
                  </Select>
                )}
                <div ref={playsOn('route', shown ?? '')}>
                  {lead}
                  <UnsavedProvider value={edits}>
                    {sections
                      .filter(s => kept.includes(s.id))
                      .map(s => (
                        <Stack
                          key={s.id}
                          data-section-body={s.id}
                          tabIndex={-1}
                          hidden={s.id !== shown}
                          gap="xl"
                          look="focus-visible:outline-2 focus-visible:outline-primary"
                        >
                          <SettingsSectionVisible
                            value={currentEntry(s.id, { shown, active, wide })}
                          >
                            {s.render()}
                          </SettingsSectionVisible>
                        </Stack>
                      ))}
                  </UnsavedProvider>
                </div>
              </Stack>
            </Inset>
          </div>
          <UnsavedBar page={edits} />
        </div>
      </div>
    </Dialog>
  )
  return <Navigation value={{ sections, jump, guard: edits.guard }}>{page}</Navigation>
}

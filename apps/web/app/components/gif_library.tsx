'use client'

import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import {
  ArrowLeft,
  ChevronLeft,
  ChevronRight,
  Ellipsis,
  FilePlus2,
  ImageOff,
  Star,
  Trash2,
} from 'lucide-react'
import { fmtSize, plural } from '../lib/bytes'
import {
  findGifs,
  GIF_LIBRARY,
  gifProblem,
  importGifs,
  type GifCollection,
  type GifFilter,
  type GifLibrary,
  type LibraryGif,
} from '../lib/gif_library'
import { labelWith, notAName } from '../lib/names'
import { longPress } from './context_menu'
import { Button, IconButton, MediaButton, SwitchRow } from './controls'
import { Grid, Row, Stack, Surface } from './layout'
import { Loaded, useRefreshOn, useSource } from './loaded'
import { useGifPlays } from './media_motion'
import { Chips, FieldError, fieldCls, useEscapeInside } from './ui'

export interface LocalGifs {
  library: GifLibrary
  canAttach: boolean
  attach: (id: string, live: () => boolean) => Promise<boolean>
}

const FILTERS = [
  { value: 'all', label: 'All' },
  { value: 'favorites', label: 'Favorites' },
  { value: 'recent', label: 'Recent' },
] as const

// Keep the number of images and object URLs bounded, independently of the size of
// the library. A browser only sees the animation while the tile is in use.
const PAGE = 6

function Preview({
  gif,
  onPick,
  manage,
  busy,
  hidden,
  canAttach,
}: {
  gif: LibraryGif
  onPick: () => void
  manage: () => void
  busy: boolean
  hidden: boolean
  canAttach: boolean
}) {
  const motion = useGifPlays(true, true)
  const [preview, setPreview] = useState<{ still: string; animation: Blob | null } | null>(null)
  const image = useRef<HTMLImageElement>(null)
  const [failed, setFailed] = useState(false)
  const [loaded, setLoaded] = useState(false)
  // The tile is keyed by the digest. Editing a label or favorite keeps its preview.
  const [picture] = useState(() => gif.picture)
  useEffect(() => {
    const request = new AbortController()
    let still: string | undefined
    void picture(request.signal).then(result => {
      if (request.signal.aborted) return
      still = URL.createObjectURL(result.still)
      setPreview({ still, animation: result.frames > 1 ? result.animation : null })
    }).catch(() => {
      if (!request.signal.aborted) setFailed(true)
    })
    return () => {
      request.abort()
      if (still) URL.revokeObjectURL(still)
    }
  }, [picture])
  const animation = !hidden && !failed && loaded && motion.plays ? preview?.animation : null
  useEffect(() => {
    const element = image.current
    if (!animation || !preview || !element) return
    const url = URL.createObjectURL(animation)
    element.src = url
    return () => {
      if (element.isConnected) element.src = preview.still
      URL.revokeObjectURL(url)
    }
  }, [animation, preview])

  const name = notAName(gif.label)
  const ready = loaded && !failed && !busy && canAttach
  return (
    <Stack gap="none" place="min-w-0">
      <MediaButton
        {...longPress(manage)}
        {...motion.point}
        label={failed ? labelWith`Preview unavailable for ${name}` : labelWith`Attach ${name}`}
        aria-disabled={!ready}
        aria-busy={!failed && !loaded}
        title={name}
        onClick={ready ? onPick : undefined}
        place="w-full"
      >
        <Surface
          as="span"
          pad="none"
          tone="highest"
          align="center"
          justify="center"
          look="aspect-video overflow-hidden"
        >
          {failed ? (
            <ImageOff size={20} aria-hidden className="text-on-surface-variant" />
          ) : preview && (
            <img
              ref={image}
              src={preview.still}
              alt=""
              draggable={false}
              onLoad={() => setLoaded(true)}
              onError={() => setFailed(true)}
              className="size-full object-contain"
            />
          )}
        </Surface>
      </MediaButton>
      <Row gap="3xs">
        {gif.favorite && <Star size={14} aria-label="Favorite" className="shrink-0 fill-current text-primary" />}
        <bdi className="min-w-0 flex-1 truncate text-xs text-on-surface">{gif.label}</bdi>
        <IconButton
          icon={Ellipsis}
          size="sm"
          label={labelWith`Manage ${name}`}
          disabled={busy}
          onClick={manage}
        />
      </Row>
    </Stack>
  )
}

type Action = { kind: 'edit'; gif: LibraryGif } | { kind: 'clear' }

function Manage({
  action,
  library,
  busy,
  problem,
  close,
  save,
}: {
  action: Action
  library: GifLibrary
  busy: boolean
  problem: string | null
  close: () => void
  save: (change: () => Promise<void>) => void
}) {
  const gif = action.kind === 'edit' ? action.gif : null
  const [label, setLabel] = useState(gif?.label ?? '')
  const [favorite, setFavorite] = useState(gif?.favorite ?? false)
  const [removing, setRemoving] = useState(!gif)
  const back = useRef<HTMLButtonElement>(null)
  const leave = useCallback(() => {
    if (busy) return true
    if (gif && removing) setRemoving(false)
    else close()
    return true
  }, [busy, gif, removing, close])
  useEscapeInside(leave)
  useLayoutEffect(() => {
    back.current?.focus()
  }, [removing])

  return (
    <Stack gap="sm">
      <Row gap="2xs">
        <IconButton icon={ArrowLeft} ref={back} label="Back" onClick={leave} disabled={busy} />
        <h3 className="text-base font-medium">
          {!gif ? 'Clear My GIFs?' : removing ? 'Remove this GIF?' : 'Manage GIF'}
        </h3>
      </Row>
      {removing || !gif ? (
        <>
          <p className="text-sm break-words">
            {gif
              ? <>Remove <bdi>{gif.label}</bdi> from My GIFs on this device?</>
              : 'Remove all GIFs, favorites and recent picks for this profile on this device?'}{' '}
            Sent messages and original files stay where they are.
          </p>
          <FieldError message={problem} />
          <Row gap="sm" justify="end" wrap>
            <Button onClick={leave} disabled={busy}>Cancel</Button>
            <Button
              variant="filled-danger"
              busy={busy}
              onClick={() => save(() => gif ? library.remove(gif.id) : library.clear())}
            >
              {gif ? 'Remove GIF' : 'Clear My GIFs'}
            </Button>
          </Row>
        </>
      ) : (
        <Stack
          as="form"
          gap="xs"
          onSubmit={e => {
            e.preventDefault()
            if (!label.trim() || busy) return
            save(() => library.update(gif.id, {
              ...(gif.label === label ? {} : { label }),
              ...(gif.favorite === favorite ? {} : { favorite }),
            }))
          }}
        >
          <Stack as="label" gap="2xs" text="sm">
            Search name
            <input
              className={fieldCls}
              maxLength={GIF_LIBRARY.label}
              value={label}
              autoComplete="off"
              spellCheck={false}
              required
              disabled={busy}
              onChange={e => setLabel(e.target.value)}
            />
          </Stack>
          <p className="text-xs text-on-surface-variant">
            Only you see this name. The file attaches as animation.gif ({fmtSize(gif.bytes)}).
          </p>
          <SwitchRow
            label="Favorite"
            checked={favorite}
            disabled={busy}
            onClick={() => setFavorite(!favorite)}
          />
          <FieldError message={problem} />
          <Row gap="xs" justify="between" wrap>
            <Button variant="danger" icon={Trash2} disabled={busy} onClick={() => setRemoving(true)}>
              Remove
            </Button>
            <Button variant="filled" type="submit" busy={busy} disabled={!label.trim()}>
              Save
            </Button>
          </Row>
        </Stack>
      )}
    </Stack>
  )
}

function Gallery({
  collection,
  query,
  filter,
  busy,
  hidden,
  canAttach,
  attach,
  manage,
  reset,
}: {
  collection: GifCollection
  query: string
  filter: GifFilter
  busy: boolean
  hidden: boolean
  canAttach: boolean
  attach: (id: string) => void
  manage: (action: Action) => void
  reset: () => void
}) {
  const [position, setPosition] = useState({ query, filter, page: 0 })
  const page = position.query === query && position.filter === filter ? position.page : 0
  const setPage = (page: number) => setPosition({ query, filter, page })
  const { items, bytes, durable, unreadable } = collection
  const matches = findGifs(items, query, filter)
  const pages = Math.ceil(matches.length / PAGE)
  const current = Math.max(0, Math.min(page, pages - 1))
  const start = current * PAGE
  const empty = !items.length && !unreadable
  return (
    <>
      {!durable && (
        <p role="status" className="text-sm text-on-surface-variant">
          Device storage is unavailable. Imported GIFs will disappear when you reload.
        </p>
      )}
      {unreadable > 0 && (
        <p role="status" className="text-sm text-error">
          Some saved GIFs cannot be read. Clear My GIFs to start over.
        </p>
      )}
      {empty ? (
        <Surface align="center" pad="md" gap="xs" tone="plain" look="text-center">
          <FilePlus2 size={28} aria-hidden className="text-on-surface-variant" />
          <h3 className="text-base font-medium">Keep your GIFs on this device</h3>
          <p className="text-sm text-on-surface-variant">
            Import up to {GIF_LIBRARY.batch} GIFs at once, {fmtSize(GIF_LIBRARY.file)} each.
            Choose one here to attach it to a draft.
          </p>
          <p className="text-xs text-on-surface-variant">
            Names and searches stay here. {durable
              ? 'GIFs stay in this browser after you sign out.'
              : 'Only GIFs you send are shared.'}
          </p>
        </Surface>
      ) : (
        <>
          {!canAttach && (
            <p role="status" className="text-sm text-on-surface-variant">
              Remove a file from the draft to attach a GIF.
            </p>
          )}
          {!matches.length ? (
            <Stack gap="xs" align="center">
              <p role="status" className="text-sm text-on-surface-variant">
                {query.trim()
                  ? 'No GIFs match this search.'
                  : filter === 'favorites'
                    ? 'Use the menu beside a GIF to mark it as a favorite.'
                    : filter === 'recent'
                      ? 'GIFs you attach will appear here.'
                      : 'No GIFs to show.'}
              </p>
              {(query.trim() || filter !== 'all') && <Button onClick={reset}>Show all GIFs</Button>}
            </Stack>
          ) : (
            <>
              <Grid cols={{ base: 2, sm: 3 }} gap="xs" data-local-gifs>
                {matches.slice(start, start + PAGE).map(gif => (
                  <Preview
                    key={gif.id}
                    gif={gif}
                    busy={busy}
                    hidden={hidden}
                    canAttach={canAttach}
                    manage={() => manage({ kind: 'edit', gif })}
                    onPick={() => attach(gif.id)}
                  />
                ))}
              </Grid>
              {pages > 1 && (
                <Row gap="sm" justify="center">
                  <IconButton
                    icon={ChevronLeft}
                    label="Previous GIFs"
                    disabled={current === 0}
                    onClick={() => setPage(current - 1)}
                  />
                  <span role="status" className="text-sm tabular-nums">
                    {current + 1} of {pages}
                  </span>
                  <IconButton
                    icon={ChevronRight}
                    label="Next GIFs"
                    disabled={current + 1 === pages}
                    onClick={() => setPage(current + 1)}
                  />
                </Row>
              )}
            </>
          )}
          <Row gap="xs" justify="between" wrap>
            <span className="text-xs text-on-surface-variant">
              {items.length} of {GIF_LIBRARY.count} GIFs · {fmtSize(bytes)} of {fmtSize(GIF_LIBRARY.bytes)}
            </span>
            <Button disabled={busy} onClick={() => manage({ kind: 'clear' })}>
              Clear My GIFs
            </Button>
          </Row>
        </>
      )}
    </>
  )
}

type Job = 'import' | 'attach' | 'edit'

export function LibraryPanel({
  local,
  focus,
  onPicked,
}: {
  local: LocalGifs
  focus: boolean
  onPicked: () => void
}) {
  const { library } = local
  const [load, source] = useSource(() => library.list(), [library])
  useRefreshOn(source, { front: true })
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState<GifFilter>('all')
  const [action, setAction] = useState<Action | null>(null)
  const [job, setJob] = useState<Job | null>(null)
  const [status, setStatus] = useState('')
  const [problem, setProblem] = useState<string | null>(null)
  const input = useRef<HTMLInputElement>(null)
  const importButton = useRef<HTMLButtonElement>(null)
  const search = useRef<HTMLInputElement>(null)
  const before = useRef<HTMLElement | null>(null)
  const ticket = useRef<object | null>(null)
  useLayoutEffect(() => () => {
    ticket.current = null
  }, [library])
  useLayoutEffect(() => {
    if (action || job || !before.current) return
    const target = before.current.isConnected && before.current !== document.body
      ? before.current : importButton.current
    before.current = null
    target?.focus({ preventScroll: true })
  }, [action, job])
  const reset = () => {
    setQuery('')
    setFilter('all')
  }
  const manage = (next: Action | null) => {
    if (ticket.current) return
    if (next && document.activeElement instanceof HTMLElement) before.current = document.activeElement
    setStatus('')
    setProblem(null)
    setAction(next)
  }

  const run = async (which: Job, work: (live: () => boolean) => Promise<void>) => {
    if (ticket.current) return
    const mine = {}
    ticket.current = mine
    const live = () => ticket.current === mine
    setStatus('')
    setProblem(null)
    setJob(which)
    try {
      await work(live)
    } catch (e) {
      if (live()) setProblem(gifProblem(e))
    } finally {
      if (live()) {
        ticket.current = null
        setJob(null)
        if (which !== 'attach') source.refresh()
      }
    }
  }
  const attach = (id: string) => void run('attach', async live => {
    const added = await local.attach(id, live)
    if (!live()) return
    if (added) onPicked()
    else setProblem('Could not attach that GIF. Check this draft and try again.')
  })
  const add = (files: FileList) => void run('import', async live => {
    const { added, known, skipped, reason } = await importGifs(library, files, live)
    if (!live()) return
    if (added > 0) reset()
    setStatus([
      added && `Imported ${plural(added, 'GIF')}.`,
      known && `${known} already in My GIFs.`,
      skipped && `Skipped ${skipped}.`,
    ].filter(Boolean).join(' '))
    setProblem(reason)
  })
  return (
    <>
      {action && (
        <Manage
          action={action}
          library={library}
          busy={!!job}
          problem={problem}
          close={() => manage(null)}
          save={work => void run('edit', async live => {
            await work()
            if (!live()) return
            // A renamed or unfavorited GIF may disappear from this filtered page.
            // The Import button survives clearing the library without raising a phone keyboard.
            before.current = focus ? search.current : importButton.current
            if (action.kind === 'clear') reset()
            setAction(null)
          })}
        />
      )}
      <Stack gap="xs" place={action ? 'hidden' : undefined}>
        <Row gap="xs">
          <input
            ref={search}
            type="search"
            autoFocus={focus}
            aria-label="Search my GIFs"
            placeholder="Search my GIFs"
            className={fieldCls}
            value={query}
            onChange={e => setQuery(e.target.value)}
            maxLength={128}
            autoComplete="off"
            spellCheck={false}
          />
          <input
            ref={input}
            hidden
            type="file"
            multiple
            accept="image/gif,.gif"
            onChange={e => {
              const files = e.currentTarget.files
              if (files?.length) add(files)
              e.currentTarget.value = ''
            }}
          />
          <Button
            ref={importButton}
            icon={FilePlus2}
            variant="tonal"
            busy={job === 'import'}
            disabled={!!job}
            label="Import GIFs"
            onClick={() => input.current?.click()}
          >
            Import
          </Button>
        </Row>
        <Chips label="My GIFs" options={FILTERS} value={filter} onChange={setFilter} />
        {status && <p role="status" className="text-xs text-on-surface-variant">{status}</p>}
        {job && <p role="status" className="text-xs text-on-surface-variant">
          {job === 'attach' ? 'Attaching GIF…' : 'Importing GIFs…'}
        </p>}
        <FieldError message={problem} />
        <Loaded load={load} what="your GIFs">
          {collection => (
            <Gallery
              collection={collection}
              canAttach={local.canAttach}
              query={query}
              filter={filter}
              hidden={action !== null}
              busy={!!job}
              attach={attach}
              manage={manage}
              reset={reset}
            />
          )}
        </Loaded>
      </Stack>
    </>
  )
}

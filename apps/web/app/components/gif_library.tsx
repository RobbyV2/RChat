'use client'

import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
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
import { useAccount, useStore } from '../lib/client/react'
import { useP2p, useP2pApp } from '../lib/client/p2p_react'
import {
  findGifs,
  GIF_LIBRARY,
  gifProblem,
  importGifs,
  openGifLibrary,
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
import { Chips, Dialog, FieldError, fieldCls, useEscapeInside } from './ui'

export interface LocalGifs {
  library: GifLibrary
  attach: ((id: string, live: () => boolean) => Promise<boolean>) | null
}

type TileAction = { kind: 'manage' } | { kind: 'full' } | { kind: 'attach'; pick(id: string): void }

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
  action,
  manage,
  busy,
  hidden,
}: {
  gif: LibraryGif
  action: TileAction
  manage: () => void
  busy: boolean
  hidden: boolean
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
    void picture(request.signal)
      .then(result => {
        if (request.signal.aborted) return
        still = URL.createObjectURL(result.still)
        setPreview({ still, animation: result.frames > 1 ? result.animation : null })
      })
      .catch(() => {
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
  const editing = action.kind === 'manage'
  const pick = editing
    ? manage
    : action.kind === 'attach' && loaded && !failed
      ? () => action.pick(gif.id)
      : undefined
  return (
    <Stack gap="none" place="min-w-0">
      <MediaButton
        {...(!editing && longPress(manage))}
        {...motion.point}
        label={
          editing
            ? labelWith`Manage ${name}`
            : failed
              ? labelWith`Preview unavailable for ${name}`
              : labelWith`Attach ${name}`
        }
        aria-disabled={busy || !pick}
        aria-busy={!failed && !loaded}
        title={name}
        onClick={busy ? undefined : pick}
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
          ) : (
            preview && (
              <img
                ref={image}
                src={preview.still}
                alt=""
                draggable={false}
                onLoad={() => setLoaded(true)}
                onError={() => setFailed(true)}
                className="size-full object-contain"
              />
            )
          )}
        </Surface>
      </MediaButton>
      <Row gap="3xs">
        {gif.favorite && (
          <Star size={14} aria-label="Favorite" className="shrink-0 fill-current text-primary" />
        )}
        <bdi className="min-w-0 flex-1 truncate text-xs text-on-surface">{gif.label}</bdi>
        {!editing && (
          <IconButton
            icon={Ellipsis}
            size="sm"
            label={labelWith`Manage ${name}`}
            disabled={busy}
            onClick={manage}
          />
        )}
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
            {gif ? (
              <>
                Remove <bdi>{gif.label}</bdi> from My GIFs on this device?
              </>
            ) : (
              'Remove all GIFs, favorites and recent picks for this profile on this device?'
            )}{' '}
            Sent messages and original files stay where they are.
          </p>
          <FieldError message={problem} />
          <Row gap="sm" justify="end" wrap>
            <Button onClick={leave} disabled={busy}>
              Cancel
            </Button>
            <Button
              variant="filled-danger"
              busy={busy}
              onClick={() => save(() => (gif ? library.remove(gif.id) : library.clear()))}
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
            save(() =>
              library.update(gif.id, {
                ...(gif.label === label ? {} : { label }),
                ...(gif.favorite === favorite ? {} : { favorite }),
              })
            )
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
            <Button
              variant="danger"
              icon={Trash2}
              disabled={busy}
              onClick={() => setRemoving(true)}
            >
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
  action,
  manage,
  reset,
}: {
  collection: GifCollection
  query: string
  filter: GifFilter
  busy: boolean
  hidden: boolean
  action: TileAction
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
            Import up to {GIF_LIBRARY.batch} GIFs at once, {fmtSize(GIF_LIBRARY.file)} each.{' '}
            {action.kind === 'manage'
              ? 'Choose a GIF to rename it or mark it as a favorite.'
              : 'Choose one here to attach it to a draft.'}
          </p>
          <p className="text-xs text-on-surface-variant">
            Names and searches stay here.{' '}
            {durable
              ? 'GIFs stay in this browser after you sign out.'
              : 'Only GIFs you send are shared.'}
          </p>
        </Surface>
      ) : (
        <>
          {action.kind === 'full' && (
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
                    ? 'Manage a GIF to mark it as a favorite.'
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
                    action={action}
                    manage={() => manage({ kind: 'edit', gif })}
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
              {items.length} of {GIF_LIBRARY.count} GIFs · {fmtSize(bytes)} of{' '}
              {fmtSize(GIF_LIBRARY.bytes)}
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

type PanelProps =
  { local: LocalGifs; focus: boolean; onPicked: () => void } | { library: GifLibrary }

export function LibraryPanel(props: PanelProps) {
  const library = 'local' in props ? props.local.library : props.library
  const focus = 'local' in props && props.focus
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
  useLayoutEffect(
    () => () => {
      ticket.current = null
    },
    [library]
  )
  useLayoutEffect(() => {
    if (action || job || !before.current) return
    const target =
      before.current.isConnected && before.current !== document.body
        ? before.current
        : importButton.current
    before.current = null
    target?.focus({ preventScroll: true })
  }, [action, job])
  const reset = () => {
    setQuery('')
    setFilter('all')
  }
  const manage = (next: Action | null) => {
    if (ticket.current) return
    if (next && document.activeElement instanceof HTMLElement)
      before.current = document.activeElement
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
  const tileAction = (): TileAction => {
    if (!('local' in props)) return { kind: 'manage' }
    const { attach } = props.local
    if (!attach) return { kind: 'full' }
    return {
      kind: 'attach',
      pick: id =>
        void run('attach', async live => {
          const added = await attach(id, live)
          if (!live()) return
          if (added) props.onPicked()
          else setProblem('Could not attach that GIF. Check this draft and try again.')
        }),
    }
  }
  const add = (files: FileList) =>
    void run('import', async live => {
      const { added, known, skipped, reason } = await importGifs(library, files, live)
      if (!live()) return
      if (added > 0) reset()
      setStatus(
        [
          added && `Imported ${plural(added, 'GIF')}.`,
          known && `${known} already in My GIFs.`,
          skipped && `Skipped ${skipped}.`,
        ]
          .filter(Boolean)
          .join(' ')
      )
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
          save={work =>
            void run('edit', async live => {
              await work()
              if (!live()) return
              // A renamed or unfavorited GIF may disappear from this filtered page.
              // The Import button survives clearing the library without raising a phone keyboard.
              before.current = focus ? search.current : importButton.current
              if (action.kind === 'clear') reset()
              setAction(null)
            })
          }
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
        {status && (
          <p role="status" className="text-xs text-on-surface-variant">
            {status}
          </p>
        )}
        {job && (
          <p role="status" className="text-xs text-on-surface-variant">
            {job === 'attach' ? 'Attaching GIF…' : 'Importing GIFs…'}
          </p>
        )}
        <FieldError message={problem} />
        <Loaded load={load} what="your GIFs">
          {collection => (
            <Gallery
              collection={collection}
              action={tileAction()}
              query={query}
              filter={filter}
              hidden={action !== null}
              busy={!!job}
              manage={manage}
              reset={reset}
            />
          )}
        </Loaded>
      </Stack>
    </>
  )
}

// Settings can manage device files even if every conversation is read-only or
// the picker shortcut is hidden. Opening settings alone loads no pictures.
export function ManageMyGifs() {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const who = useStore(s => (s.guest ? null : (s.me?.username ?? null)))
  const peer = useP2pApp()
  const ik = useP2p(s => s.me)
  const hosted = useMemo(
    () => (who && !session.aborted ? openGifLibrary(account, null) : null),
    [account, session, who]
  )
  const device = useMemo(
    () => (peer && ik && who && !session.aborted ? openGifLibrary(account, peer) : null),
    [account, session, who, peer, ik]
  )
  const [selection, setSelection] = useState<GifLibrary | null>(null)
  const current = selection && !session.aborted && (selection === hosted || selection === device)
  useEffect(() => {
    if (selection && !current) setSelection(null)
  }, [selection, current])
  if (!hosted) return null
  return (
    <Row gap="xs" wrap>
      <Button variant="tonal" aria-haspopup="dialog" onClick={() => setSelection(hosted)}>
        Manage My GIFs
      </Button>
      {device && (
        <Button aria-haspopup="dialog" onClick={() => setSelection(device)}>
          Manage P2P GIFs
        </Button>
      )}
      {selection && current && (
        <Dialog
          title={selection === hosted ? 'My GIFs' : 'My P2P GIFs'}
          layer="confirm"
          onClose={() => setSelection(null)}
        >
          <Stack gap="sm">
            <p className="text-sm text-on-surface-variant">
              {selection === hosted
                ? 'For this account on this device. P2P identities have separate libraries.'
                : 'For the current P2P identity on this device.'}
            </p>
            <LibraryPanel library={selection} />
          </Stack>
        </Dialog>
      )}
    </Row>
  )
}

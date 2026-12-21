'use client'

import { memo, useCallback, useRef, useState } from 'react'
import { ask, asked, previewUrlOf } from '../lib/asks'
import { useAccount } from '../lib/client/react'
import { refusalOf } from '../lib/api_errors'
import { notAName } from '../lib/names'
import { onlineGif, type GifLink } from '../lib/online_gif'
import type { Gif } from '../lib/types'
import { Button, Chip, MediaButton } from './controls'
import { Grid, Inset, Row, Stack, Surface } from './layout'
import { Loaded, More, useAccountPages } from './loaded'
import { FieldError, fieldCls } from './ui'
import { StillFrame, useGifPlays } from './media_motion'
import { LibraryPanel, type LocalGifs } from './gif_library'

export type { LocalGifs }

export interface OnlineGifs {
  instant: boolean
  pick: (url: GifLink) => boolean
}

// The server uses the same refusal for a disabled GIF switch and a missing provider. Site
// administrators can fix either from the GIF feature row, so offer that route after the request
// tells us what is missing.
export const isMissingGifProvider = (error: unknown): boolean => {
  const refusal = refusalOf(error)
  return refusal.kind === 'off_site' && refusal.control === 'gifs'
}

function ProviderSetup({ configure }: { configure: () => void }) {
  return (
    <Surface tone="low" radius="md" pad="sm">
      <Stack gap="2xs">
        <p className="text-sm font-medium">Online GIFs need a provider</p>
        <p className="text-xs text-on-surface-variant">
          Set up a GIF provider in site administration. Searches and previews stay on this site.
        </p>
        <Button onClick={configure}>Configure GIF provider</Button>
      </Stack>
    </Surface>
  )
}

const Tile = memo(function Tile({ gif, onPick }: { gif: Gif; onPick: (url: GifLink) => void }) {
  const account = useAccount()
  const media = onlineGif(gif)
  const picture = useRef<HTMLImageElement>(null)
  const motion = useGifPlays(true)
  const [failed, setFailed] = useState(false)
  if (failed || !media)
    return <span className="text-xs text-on-surface-variant">Preview unavailable</span>
  const { label, path, link } = media
  return (
    <MediaButton
      {...motion.point}
      data-gif={gif.id}
      title={notAName(label)}
      label={notAName(label)}
      onClick={() => onPick(link)}
    >
      <img
        ref={picture}
        src={previewUrlOf(account, path)}
        alt=""
        width={gif.width}
        height={gif.height}
        loading="lazy"
        draggable={false}
        referrerPolicy="no-referrer"
        onError={() => setFailed(true)}
        className={`h-auto w-full bg-surface-container-highest object-cover${motion.plays ? '' : ' invisible'}`}
      />
      <StillFrame img={picture} shown={!motion.plays} look="object-cover" />
    </MediaButton>
  )
})

function OnlinePanel({
  focus,
  online,
  configure,
  onPicked,
}: {
  focus: boolean
  online: OnlineGifs
  configure?: () => void
  onPicked: () => void
}) {
  const [text, setText] = useState('')
  const [problem, setProblem] = useState<string | null>(null)
  const [missingProvider, setMissingProvider] = useState(false)
  const q = text.trim()
  const currentQuery = useRef(q)
  currentQuery.current = q
  const [load] = useAccountPages<Gif>(
    cursor => {
      const request = q ? ask.searchGifs(q, cursor) : ask.trendingGifs(cursor)
      return asked(
        request,
        page => {
          if (currentQuery.current === q) setMissingProvider(false)
          return page
        },
        error => {
          if (currentQuery.current === q && isMissingGifProvider(error)) setMissingProvider(true)
          throw error
        }
      )
    },
    gif => gif.id,
    [q],
    { delayMs: q ? 300 : 0 }
  )
  if (missingProvider && configure) return <ProviderSetup configure={configure} />
  const pick = useCallback(
    (url: GifLink) => {
      if (online.pick(url)) onPicked()
      else setProblem('Could not add that GIF. Check this draft and try again.')
    },
    [online, onPicked]
  )
  return (
    <Stack gap="xs" data-online-gifs>
      <input
        type="search"
        autoFocus={focus}
        spellCheck={false}
        autoComplete="off"
        value={text}
        maxLength={100}
        onChange={e => {
          setProblem(null)
          setText(e.target.value)
        }}
        placeholder="Search online GIFs"
        aria-label="Search online GIFs"
        className={fieldCls}
      />
      <p className="text-xs text-on-surface-variant">
        Searches go through this site to its GIF provider.{' '}
        {online.instant ? 'Choose a GIF to send it.' : 'Choose a GIF to add its link.'}
      </p>
      <FieldError message={problem} />
      <Loaded load={load} empty="No GIFs match that." what="online GIFs">
        {pages => (
          <>
            <Grid cols={{ base: 2, sm: 3 }} gap="xs" data-gif-results>
              {pages.items.map(gif => (
                <Tile key={gif.id} gif={gif} onPick={pick} />
              ))}
            </Grid>
            <More pages={pages} />
          </>
        )}
      </Loaded>
    </Stack>
  )
}

// The two searches never share text, results or file actions. Visiting My GIFs never
// starts an online request, even when the site offers a provider.
export function GifPanel({
  local,
  online,
  configure,
  focus,
  onPicked,
}: {
  local: LocalGifs | null
  online: OnlineGifs | null
  configure?: () => void
  focus: boolean
  onPicked: () => void
}) {
  const [remote, setRemote] = useState(false)
  return (
    <Inset pad="sm" place="min-h-0 flex-1 overflow-y-auto overscroll-contain">
      <Stack gap="xs">
        {!online && configure && <ProviderSetup configure={configure} />}
        {local && online && (
          <Row gap="2xs" role="group" aria-label="GIF source">
            <Chip on={!remote} onClick={() => setRemote(false)}>
              My GIFs
            </Chip>
            <Chip on={remote} onClick={() => setRemote(true)}>
              Online
            </Chip>
          </Row>
        )}
        {local && (!online || !remote) ? (
          <LibraryPanel local={local} focus={focus} onPicked={onPicked} />
        ) : (
          online && (
            <OnlinePanel online={online} configure={configure} focus={focus} onPicked={onPicked} />
          )
        )}
      </Stack>
    </Inset>
  )
}

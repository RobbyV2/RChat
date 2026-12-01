'use client'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Rss, Trash2, ArrowRightLeft, X } from 'lucide-react'
import { readLocal, writeLocal } from '../lib/settings'
import { useP2p } from '../lib/client/p2p_react'
import { useAccount } from '../lib/client/react'
import { useHostedServer, useP2pRoom, usePlaceOnScreen, useLive } from '../lib/place/react'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { following, openFollowing, type Following } from '../lib/place/following'
import type { HostedServer, P2pRoom } from '../lib/place/place'
import type { SubscriptionRow } from '../lib/place/channel_subscriptions'
import type { DeliveryState } from '../lib/channel_follows'
import type { ActiveDialog } from '../lib/store_types'
import { useStore, errorText } from '../lib/store'
import { Button, IconButton } from './controls'
import { Dialog, FieldError, fieldCls } from './ui'
import { Row, Stack, Surface } from './layout'
import { Loaded } from './loaded'

export function FollowChannelButton({ channel, name }: { channel: string; name: string }) {
  const place = usePlaceOnScreen()
  if (!place || (place.kind !== 'hostedServer' && place.kind !== 'p2pRoom')) return null
  const f = featureAt(following, place)
  return !isUnsupported(f) && f.canFollow(channel) ? (
    <IconButton
      icon={Rss}
      label="Follow channel"
      onClick={() => openFollowing(place, channel, name, 'add')}
    />
  ) : null
}

export function FollowSettingsButtons({
  place,
  channel,
  name,
  announces,
}: {
  place: HostedServer | P2pRoom
  channel: string
  name: string
  announces: boolean
}) {
  const f = featureAt(following, place)
  if (isUnsupported(f)) return null
  return (
    <Row gap="sm" wrap>
      {announces && f.canSeeFollowers(channel) && (
        <Button onClick={() => openFollowing(place, channel, name, 'followers')}>
          Followers ({f.count(channel) ?? 0})
        </Button>
      )}
      {f.canManage(channel) && (
        <Button onClick={() => openFollowing(place, channel, name, 'subscriptions')}>
          Follows
        </Button>
      )}
    </Row>
  )
}

type Req = Extract<ActiveDialog, { kind: 'following' }>
export function stateLine(s: DeliveryState, server: string, channel: string, peer: boolean) {
  if (s === 'live') return 'Live'
  if ('ended' in s)
    return s.ended === 'not_announcement'
      ? `Ended: #${channel} is no longer an announcement channel.`
      : s.ended === 'source_deleted'
        ? `Ended: #${channel} was deleted.`
        : `Ended: ${server} removed this follow.`
  switch (s.paused) {
    case 'site_off':
      return 'Paused: following is turned off on this site.'
    case 'source_off':
      return `Paused: ${server} turned off following.`
    case 'destination_off':
      return 'Paused: this server turned off following.'
    case 'channel_off':
      return "Paused: this channel doesn't take followed channels."
    case 'owner_cant_see':
      return `Paused: its owner can't see #${channel}. Take it over to resume.`
    case 'no_owner':
      return peer
        ? 'Paused: its owner left this server. Take it over to resume.'
        : "Paused: its owner's account is gone. Take it over to resume."
    case 'source_removed':
      return 'Paused: the source no longer lists this follow.'
  }
}

export function FollowDialog({ request: r }: { request: Req }) {
  const account = useAccount(),
    h = useHostedServer(r.peer ? null : r.server),
    p = useP2pRoom(r.peer ? r.server : null)
  const place = r.peer ? p : h
  const close = () => {
    if (account.store.getState().activeDialog === r) account.store.getState().closeDialog()
  }
  if (!place) return null
  const f = featureAt(following, place)
  if (isUnsupported(f)) return null
  const allowed =
    r.pane === 'add'
      ? f.canFollow(r.channel)
      : r.pane === 'subscriptions'
        ? f.canManage(r.channel)
        : f.canSeeFollowers(r.channel)
  if (!allowed)
    return (
      <Dialog title="Channel following" onClose={close}>
        <p>This channel is unavailable.</p>
      </Dialog>
    )
  return (
    <Dialog
      title={
        r.pane === 'add'
          ? 'Follow #' + r.name
          : r.pane === 'followers'
            ? 'Followers of #' + r.name
            : 'Follows in #' + r.name
      }
      onClose={close}
    >
      {r.pane === 'add' ? <Add r={r} f={f} close={close} /> : <Review r={r} f={f} />}
    </Dialog>
  )
}
function Add({ r, f, close }: { r: Req; f: Following; close: () => void }) {
  const account = useAccount(),
    [dest, setDest] = useState<Awaited<ReturnType<Following['targets']>>['items'] | null>(null)
  const [server, setServer] = useState(''),
    [ch, setCh] = useState(''),
    [search, setSearch] = useState('')
  const [next, setNext] = useState<number | null>(null),
    [loading, setLoading] = useState(false)
  const [saving, setSaving] = useState(false),
    [error, setError] = useState<string | null>(null)
  const generation = useRef(0)
  const more = useCallback(
    async (offset: number, stamp: number) => {
      setLoading(true)
      try {
        const page = await f.targets(offset)
        if (stamp !== generation.current) return
        setDest(prev => (offset ? [...(prev ?? []), ...page.items] : page.items))
        setNext(page.next)
      } catch (e) {
        if (stamp === generation.current) setError(errorText(e))
      } finally {
        if (stamp === generation.current) setLoading(false)
      }
    },
    [f]
  )
  useEffect(() => {
    setDest(null)
    setNext(null)
    setServer('')
    setCh('')
    const stamp = ++generation.current
    void more(0, stamp)
    return () => {
      generation.current++
    }
  }, [more])
  const choices = (dest ?? []).filter(s => s.name.toLowerCase().includes(search.toLowerCase()))
  const selected = dest?.find(s => s.server === server),
    able = selected?.channels.some(c => c.id === ch && c.takes)
  const peerName = useSourceName(r)
  const origin =
    useStore(st => (!r.peer ? st.servers[r.server]?.display_name : null)) ??
    (r.peer ? peerName : r.server)
  async function submit() {
    if (!able || saving) return
    setSaving(true)
    setError(null)
    try {
      await f.follow(r.channel, server, ch)
      if (account.store.getState().activeDialog === r) {
        account.store.getState().showToast(`Following #${r.name} in ${selected?.name}.`)
        close()
      }
    } catch (e) {
      setError(errorText(e))
    } finally {
      setSaving(false)
    }
  }
  return (
    <Stack gap="md">
      <p className="text-sm text-on-surface-variant">{origin}</p>
      {dest === null && !error ? (
        <p role="status">Loading servers…</p>
      ) : dest?.length === 0 && next === null ? (
        <p>
          You can't add follows in any of your servers. You need Manage webhooks in the server the
          posts go to.
        </p>
      ) : (
        <>
          <label className="block">
            Find a server
            <input
              className={fieldCls}
              value={search}
              onChange={e => {
                setSearch(e.target.value)
              }}
            />
          </label>
          <label className="block">
            Server
            <select
              aria-label="Server"
              className={fieldCls}
              value={server}
              onChange={e => {
                setServer(e.target.value)
                setCh('')
              }}
            >
              <option value="">Choose a server</option>
              {choices.map(s => (
                <option key={s.server} value={s.server}>
                  {s.name}
                </option>
              ))}
            </select>
          </label>
          {next !== null && (
            <Button disabled={loading} onClick={() => void more(next, generation.current)}>
              More servers
            </Button>
          )}
          <label className="block">
            Channel
            <select
              aria-label="Channel"
              className={fieldCls}
              value={ch}
              disabled={!selected}
              onChange={e => setCh(e.target.value)}
            >
              <option value="">Choose a channel</option>
              {selected?.channels.map(c => (
                <option key={c.id} value={c.id} disabled={!c.takes}>
                  #{c.name}
                  {!c.takes ? " · Doesn't take followed channels" : ''}
                </option>
              ))}
            </select>
          </label>
          <p className="text-sm">
            New posts in #{r.name} appear there. Managers of {origin} see that server's name.
          </p>
        </>
      )}
      <p className="text-sm text-on-surface-variant">
        {r.peer
          ? "Servers on a site can't follow this channel yet."
          : "Peer-to-peer servers can't follow this channel yet."}
      </p>
      <FieldError message={error} />
      <Row gap="sm" justify="end">
        <Button onClick={close}>Cancel</Button>
        <Button disabled={!able || saving} onClick={() => void submit()}>
          Follow
        </Button>
      </Row>
    </Stack>
  )
}
function useSourceName(r: Req) {
  const place = useP2pRoom(r.peer ? r.server : null)
  return place?.app.useP2p.getState().servers[r.server]?.name ?? 'Server'
}
function Review({ r, f }: { r: Req; f: Following }) {
  const account = useAccount(),
    subs = r.pane === 'subscriptions'
  const source = useMemo(
    () => (subs ? f.subscriptions(r.channel) : f.followers(r.channel)),
    [subs, f, r.channel]
  )
  const updated = useStore(st =>
    !r.peer ? st.servers[r.server]?.channels.find(c => String(c.id) === r.channel) : undefined
  )
  const peerView = useP2p(st => (r.peer ? st.servers[r.server] : undefined))
  useEffect(() => {
    source.refresh()
  }, [source, updated, peerView])
  const load = useLive(
    source as import('../lib/load').PagesSource<
      SubscriptionRow | import('../lib/place/channel_subscriptions').FollowerRow
    >
  )
  const [moving, setMoving] = useState<string | null>(null),
    [error, setError] = useState<string | null>(null),
    [busy, setBusy] = useState(false)
  const act = async (fn: () => Promise<void>) => {
    setError(null)
    setBusy(true)
    try {
      await fn()
      source.refresh()
      setMoving(null)
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  const remove = (id: string, name: string) =>
    account.store.getState().askConfirm({
      title: `Remove ${name}?`,
      body: subs
        ? 'Copies already here stay. New posts stop arriving.'
        : 'Copies it already has stay. It gets no new posts.',
      confirm: subs ? 'Remove follow' : 'Remove follower',
      action: () => void act(() => (subs ? f.remove(id) : f.removeFollower(r.channel, id))),
    })
  return (
    <>
      <FieldError message={error} />
      <Loaded
        load={load}
        what={subs ? 'follows' : 'followers'}
        empty={
          subs
            ? 'This channel follows no channels. Open an announcement channel and choose Follow.'
            : 'No servers follow this channel.'
        }
      >
        {page => (
          <Stack gap="md">
            {page.items.map(row => {
              const sub = 'channel' in row ? row : null,
                name = sub ? `${sub.server} › #${sub.channel}` : 'name' in row ? row.name : 'Server'
              return (
                <Surface key={row.id} radius="md" tone="high" pad="md">
                  <Row gap="sm" align="center">
                    <strong className="min-w-0 flex-1 truncate">{name}</strong>
                    {sub && (
                      <IconButton
                        icon={ArrowRightLeft}
                        label="Move"
                        disabled={busy}
                        onClick={() => setMoving(moving === row.id ? null : row.id)}
                      />
                    )}
                    <IconButton
                      icon={Trash2}
                      label={subs ? 'Remove follow' : 'Remove follower'}
                      disabled={busy}
                      onClick={() => remove(row.id, name)}
                    />
                  </Row>
                  {sub?.owner && <p>by {sub.owner}</p>}
                  {!!row.at && (
                    <p className="text-sm">Since {new Date(row.at).toLocaleDateString()}</p>
                  )}
                  <p className="text-sm">
                    {stateLine(row.state, sub?.server ?? name, sub?.channel ?? r.name, r.peer)}
                  </p>
                  {sub?.error && <p className="text-sm">{sub.error}</p>}
                  {sub &&
                    sub.state !== 'live' &&
                    'paused' in sub.state &&
                    ['no_owner', 'owner_cant_see'].includes(sub.state.paused) && (
                      <Button disabled={busy} onClick={() => void act(() => f.takeOver(row.id))}>
                        Take over
                      </Button>
                    )}
                  {moving === row.id && (
                    <label className="block">
                      Move into
                      <select
                        className={fieldCls}
                        value=""
                        onChange={e => {
                          const ch = e.target.value
                          if (ch) void act(() => f.move(row.id, ch))
                        }}
                      >
                        <option value="">Choose a channel</option>
                        {f
                          .localChannels()
                          .filter(c => c.id !== r.channel)
                          .map(c => (
                            <option key={c.id} disabled={!c.takes} value={c.id}>
                              #{c.name}
                            </option>
                          ))}
                      </select>
                    </label>
                  )}
                </Surface>
              )
            })}
            {page.more && <Button onClick={page.more}>Load more</Button>}
          </Stack>
        )}
      </Loaded>
    </>
  )
}

export function FollowNotice({ channel, name }: { channel: string; name: string }) {
  const place = usePlaceOnScreen()
  const peerView = useP2p(st => (place?.kind === 'p2pRoom' ? st.servers[place.room] : undefined))
  const counts = useStore(st =>
    place?.kind === 'hostedServer'
      ? st.servers[place.server]?.channels.find(c => String(c.id) === channel)?.follows
      : undefined
  )
  if (!place || (place.kind !== 'hostedServer' && place.kind !== 'p2pRoom')) return null
  const f = featureAt(following, place)
  if (isUnsupported(f) || !f.canManage(channel)) return null
  if (place.kind === 'hostedServer' && (!counts || (!counts.paused && !counts.ended))) return null
  if (
    place.kind === 'p2pRoom' &&
    !place.app.p2pServer.followingLists(place.room, channel).follows.some(s => s.state !== 'live')
  )
    return null
  return (
    <ReviewNotice place={place} channel={channel} name={name} f={f} revision={counts ?? peerView} />
  )
}
function ReviewNotice({
  place,
  channel,
  name,
  f,
  revision,
}: {
  place: HostedServer | P2pRoom
  channel: string
  name: string
  f: Following
  revision: unknown
}) {
  const page = useMemo(() => f.subscriptions(channel), [f, channel]),
    load = useLive(page)
  const [hidden, setHidden] = useState<string[]>([])
  useEffect(() => {
    page.refresh()
  }, [page, revision])
  const key = (row: SubscriptionRow) =>
    place.account.conn.scoped(
      'rchat_follow_notice_' +
        (place.kind === 'hostedServer'
          ? place.account.store.getState().me?.username
          : place.app.useP2p.getState().me) +
        '_' +
        row.id +
        '_' +
        JSON.stringify(row.state)
    )
  return (
    <Loaded load={load} skeleton={null} empty={null} what="follows">
      {list => {
        const row = list.items.find(
          r => r.state !== 'live' && !hidden.includes(key(r)) && readLocal(key(r)) !== '1'
        )
        if (!row) return null
        return (
          <Row gap="sm" role="status" wrap>
            <span>
              A followed channel stopped sending.{' '}
              {stateLine(row.state, row.server, row.channel, place.kind === 'p2pRoom')}
            </span>
            <Button onClick={() => openFollowing(place, channel, name, 'subscriptions')}>
              Review
            </Button>
            <IconButton
              icon={X}
              label="Dismiss"
              onClick={() => {
                const k = key(row)
                writeLocal(k, '1')
                setHidden(v => [...v, k])
              }}
            />
          </Row>
        )
      }}
    </Loaded>
  )
}

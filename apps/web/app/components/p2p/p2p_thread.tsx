'use client'
import { useMemo } from 'react'
import { FORUMS_ENABLED, replyProblem, withActivity } from '../../lib/forum/rules'
import type { Forum } from '../forum/compose'
import { ThreadActions } from '../forum/post_actions'
import { Name } from '../name'
import { p2pName } from '../../lib/names'
import { RuleHiddenRow, useRuleHidden, useShown } from './rule_hide'
import { useNow } from '../timeout_dialog'
import { Surface } from '../layout'
import { withP2pIdentity } from '../../lib/client/p2p_react'
import { useP2pApp, useP2p } from '../../lib/client/p2p_react'
import { ChannelCanContext, useChannelCan } from '../../lib/place/use_rights'
import type { P2pThread } from '../../lib/p2p/app'
import { PlaceProvider } from '../../lib/place/react'
import ThreadPanel from '../thread_panel'
import { P2pDm, P2pRoom } from '../../lib/place/place'

// The thread of a P2P server channel or conversation beside it (full screen on phones): the
// thread panel with the room's or the conversation's place around it.

function P2pThreadPanelBody() {
  const t = useP2p(s => s.thread)
  const known = useP2p(s => !s.thread?.ch || s.servers[s.thread.room] !== undefined)
  return t && known ? <ThreadOf key={`${t.room}/${t.root}`} t={t} /> : null
}

function ForumThread({ t, forum }: { t: P2pThread; forum: Forum }) {
  const app = useP2pApp()!
  const contacts = useP2p(s => s.contacts)
  const messages = useMemo(() => (t.head ? [t.head, ...t.messages] : t.messages), [t])
  const byId = useMemo(() => new Map(messages.map(m => [m.id, m])), [messages])
  const blocked = useMemo(
    () => new Set(contacts.filter(c => c.state === 'blocked').map(c => c.ik)),
    [contacts]
  )
  const hidden = useRuleHidden(app, t.room, t.ch, messages, forum.actor.id)
  const shown = useShown()
  const now = useNow(true, 60000) / 1000
  const root = t.head
  const post = root?.forum?.post
  const last = Math.max(root?.ts ?? 0, root?.lastReply ?? 0, t.messages.at(-1)?.ts ?? 0)
  const problem = post
    ? replyProblem(withActivity(post.state, forum.options, last / 1000, now), forum.actor)
    : 'Post unavailable'
  const unavailable = (id: string) => {
    const p = byId.get(id)
    return (
      !p || blocked.has(p.sender) || !!(p.forum?.post?.editor && blocked.has(p.forum.post.editor))
    )
  }
  const gate = !root || unavailable(root.id) ? 'Post unavailable' : problem
  return (
    <ThreadPanel
      composer={
        gate ? (
          <Surface pad="md" tone="plain" text="sm" role="status">
            {gate}
          </Surface>
        ) : undefined
      }
      decorate={(id, head, content) => {
        const message = byId.get(id)
        if (!message || !root || unavailable(id))
          return (
            <Surface pad="sm" tone="plain" text="sm">
              Message unavailable
            </Surface>
          )
        if (!hidden.settled) return null
        if (hidden.has(id) && !shown.has(id)) return <RuleHiddenRow onShow={() => shown.show(id)} />
        return (
          <>
            {head && post?.editor && (
              <Surface pad="sm" tone="plain" text="sm">
                <span>
                  Edited by <Name of={p2pName(app.memberName(t.room, post.editor))} />
                </span>
              </Surface>
            )}
            {content}
            {!unavailable(root.id) && <ThreadActions message={message} root={root} forum={forum} />}
          </>
        )
      }}
    />
  )
}

function ThreadOf({ t }: { t: P2pThread }) {
  const identity = useP2pApp()!
  const forum = useP2p(s => s.servers[t.room]?.channels.find(c => c.id === t.ch)?.forum)
  const home = t.ch ? P2pRoom.open(identity, t.room) : P2pDm.open(identity, t.room)
  const held = useChannelCan(home, t.ch)
  const place = t.ch
    ? P2pRoom.open(identity, t.room, 'thread')
    : P2pDm.open(identity, t.room, 'thread')
  return (
    <ChannelCanContext.Provider value={held}>
      <PlaceProvider place={place}>
        <div data-p2p-thread className="contents">
          {FORUMS_ENABLED && forum && t.ch ? (
            <ForumThread t={t} forum={{ ...forum, room: t.room, ch: t.ch }} />
          ) : (
            <ThreadPanel />
          )}
        </div>
      </PlaceProvider>
    </ChannelCanContext.Provider>
  )
}

export const P2pThreadPanel = withP2pIdentity(P2pThreadPanelBody)

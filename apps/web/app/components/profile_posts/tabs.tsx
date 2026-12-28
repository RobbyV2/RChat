'use client'

import { useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { restoreLayerFocus } from '../../lib/layer_focus'
import type { PostSource } from '../../lib/profile_posts/model'
import { Tab } from '../controls'
import { Row, Stack } from '../layout'
import { PostList } from './list'
import type { OpenAuthor } from './post'

export type ProfileSection = 'profile' | 'posts' | 'following' | 'new'

const tabs = ['profile', 'posts', 'following'] as const
const labels = { profile: 'Profile', posts: 'Posts', following: 'Following' }

interface Props {
  initial: ProfileSection
  author: string
  name: ReactNode
  source: PostSource
  open: OpenAuthor
  children?: ReactNode
  access?: { posts: boolean; following: boolean; compose: boolean }
}

export function ProfileTabs(props: Props) {
  const { source, author, initial } = props
  // A profile change also drops the old editor, its cursors and any pending requests.
  return <Sections key={JSON.stringify([source.kind, source.viewer, author, initial])} {...props} />
}

function Sections({ initial, author, name, source, open, children, access }: Props) {
  const id = useId()
  const currentTab = useRef<HTMLButtonElement>(null)
  const focused = useRef<HTMLElement | null>(null)
  const [requested, select] = useState(initial)
  const peer = source.kind === 'peer'
  const posts = peer || access?.posts === true
  const own = posts && source.viewer === author
  const available = {
    profile: !!children,
    posts,
    following: own && (peer || access?.following === true),
    new: own && (peer || access?.compose === true),
  }
  // Forget a revoked selection before rendering a list. Restoring the permission
  // later must not reopen a composer or the viewer's private Following feed.
  const section = available[requested] ? requested : posts ? 'posts' : 'profile'
  if (section !== requested) select(section)
  const active = section === 'new' ? 'posts' : section
  const visible = tabs.filter(tab => available[tab])

  useLayoutEffect(() => {
    // A removed tab or editor can leave focus on the document. Keep an editor's
    // autofocus and the focus of any intervening dialog intact.
    const before = focused.current
    const tab = currentTab.current
    if (!before || before.isConnected || !tab) return
    focused.current = null
    restoreLayerFocus(tab)
    if (document.activeElement === tab)
      tab.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' })
  }, [section, available.new])

  if (!visible.length) return <p role="status">These posts are unavailable.</p>
  return (
    <Stack
      gap="lg"
      place="mx-auto w-full max-w-2xl"
      onFocusCapture={event => {
        focused.current = event.target
      }}
      onBlurCapture={event => {
        if (event.relatedTarget) focused.current = null
      }}
    >
      <Row role="tablist" aria-label="Profile" gap="xs" wrap>
        {visible.map(tab => (
          <Tab
            key={tab}
            ref={active === tab ? currentTab : undefined}
            id={id + tab}
            aria-controls={id + tab + '-panel'}
            selected={active === tab}
            place="min-w-0 max-w-full grow"
            onClick={() => select(tab)}
          >
            <span className="min-w-0 wrap-anywhere">{labels[tab]}</span>
          </Tab>
        ))}
      </Row>
      {visible.map(tab => (
        <div
          key={tab}
          role="tabpanel"
          id={id + tab + '-panel'}
          aria-labelledby={id + tab}
          hidden={active !== tab}
          // A profile starts with the banner and picture controls. Tab goes straight to
          // those, while feed panels start with a heading and need their own focus stop.
          tabIndex={active === tab && tab !== 'profile' ? 0 : -1}
          className="min-w-0 rounded-lg outline-offset-2 focus-visible:outline-2 focus-visible:outline-primary"
        >
          {tab !== active ? null : tab === 'profile' ? (
            children
          ) : (
            <Stack gap="md">
              <h3 className="min-w-0 text-lg font-semibold wrap-anywhere">
                {tab === 'following' ? (
                  'Posts from people you follow'
                ) : (
                  <>
                    <span className="sr-only">Posts by </span>
                    {name}
                  </>
                )}
              </h3>
              <PostList
                key={tab === 'posts' && available.new ? 'writable' : 'reader'}
                source={source}
                view={tab === 'following' ? null : { author }}
                compose={section === 'new'}
                open={(post, anchor) => {
                  if (post.author !== author) return open(post, anchor)
                  const next = available.profile ? 'profile' : 'posts'
                  select(next)
                  anchor.ownerDocument.getElementById(id + next)?.focus()
                }}
              />
            </Stack>
          )}
        </div>
      ))}
    </Stack>
  )
}

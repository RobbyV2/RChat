export const FORUMS_ENABLED = true

export const POST_TYPES = [
  'discussion',
  'question',
  'announcement',
  'poll',
  'media',
  'link',
] as const
export type PostType = (typeof POST_TYPES)[number]
export const isPostType = (type: unknown): type is PostType =>
  typeof type === 'string' && POST_TYPES.some(t => t === type)
export const SORTS = ['activity', 'new', 'replies', 'top', 'hot'] as const
export type Sort = (typeof SORTS)[number]
export type Votes = 'off' | 'up' | 'updown'
export type Vote = 1 | 0 | -1
export const PEER_VOTE_PRIVACY = 'Votes are signed. Peers can see who cast each vote.'
export const ARCHIVE_DELAYS = [0, 3600, 86400, 259200, 604800, 2592000] as const
export const sortChoices = (votes: Votes): readonly Sort[] =>
  votes === 'off' ? SORTS.filter(type => type !== 'top' && type !== 'hot') : SORTS

export interface ForumTag {
  id: string
  name: string
  emoji?: string
  color?: number
  mod?: true
  pos: number
}

export interface ForumOptions {
  guidelines: string
  tags: readonly ForumTag[]
  require_tag: boolean
  layout: 'list' | 'gallery'
  sort: Sort
  votes: Votes
  default_reaction: string | null
  types: readonly PostType[]
  templates: Partial<Record<PostType, string>>
  default_type: PostType
  posting: 'members' | 'moderators' | 'roles'
  post_roles: readonly string[]
  reply_slowmode: number
  archive_after: number
  close_solved_after: number
  hide_downloads: boolean
  auto_follow: boolean
}

export const defaultForum: ForumOptions = {
  guidelines: '',
  tags: [],
  require_tag: false,
  layout: 'list',
  sort: 'activity',
  votes: 'off',
  default_reaction: null,
  types: ['discussion'],
  templates: {},
  default_type: 'discussion',
  posting: 'members',
  post_roles: [],
  reply_slowmode: 0,
  archive_after: 259200,
  close_solved_after: 0,
  hide_downloads: false,
  auto_follow: true,
}

export const presets = {
  Discussion: {},
  'Questions and answers': {
    types: ['question', 'discussion'],
    default_type: 'question',
    votes: 'up',
    close_solved_after: 604800,
  },
  'Ideas and feedback': { types: ['discussion', 'poll'], votes: 'updown', sort: 'hot' },
  Media: { types: ['media'], default_type: 'media', layout: 'gallery', votes: 'up', sort: 'new' },
  Announcements: { types: ['announcement'], default_type: 'announcement', posting: 'moderators' },
} as const satisfies Record<string, Partial<ForumOptions>>

// A preset changes the shape of the board. Access, existing tags, required tags,
// guidelines, templates and moderation choices survive unless explicitly set.
export function applyPreset(
  options: ForumOptions,
  preset: (typeof presets)[keyof typeof presets]
): ForumOptions {
  const { types, default_type, votes, sort, layout, close_solved_after } = defaultForum
  return { ...options, types, default_type, votes, sort, layout, close_solved_after, ...preset }
}

export function composeTypes(options: ForumOptions, actor: ForumActor, polls: boolean) {
  return options.types.filter(
    t => t !== 'media' && (t !== 'announcement' || actor.moderator) && (t !== 'poll' || polls)
  )
}

export const FORUM_LIMIT = {
  title: 150,
  tags: 50,
  tagName: 24,
  roles: 50,
  attached: 5,
  pins: 5,
  faq: 50,
  guidelines: 4000,
  template: 2000,
  slow: 21600,
} as const

export const cleanLabel = (s: string) =>
  s
    .replace(/\s+/gu, ' ')
    .replace(/[\p{Cc}\p{Cf}\p{Cs}\u034f\ufe00-\ufe0f]/gu, '')
    .trim()
    .normalize('NFC')

export function titleFrom(body: string, max = FORUM_LIMIT.title) {
  for (const line of body.split('\n')) {
    const value = cleanLabel(line.trim().replace(/^(?:#{1,6}|>|[-*+]|\d+\.)\s+/u, ''))
    if (value) return Array.from(value).slice(0, max).join('')
  }
  return 'Untitled post'
}

export interface ForumActor {
  id: string
  moderator: boolean
  send: boolean
  roles: readonly string[]
}

export interface Opening {
  title: string
  ptype: PostType
  tags: readonly string[]
}

export interface PostState extends Opening {
  author: string
  closed: { by: string | null } | null
  locked: boolean
  archived: boolean
  wiki: boolean
  slow: number
  pin: number | null
  faq: number | null
  answer: string | null
}

export interface Needs {
  text: boolean
  link: boolean
  attachment: boolean
  media: boolean
  poll: boolean
}

export function typeProblem(type: PostType, options: ForumOptions, actor: ForumActor, has: Needs) {
  if (!options.types.includes(type)) return 'This post type is off in this forum'
  switch (type) {
    case 'announcement':
      if (!actor.moderator) return 'Only moderators can post announcements'
      break
    case 'poll':
      return has.poll ? null : 'A poll post needs a poll'
    case 'media':
      return has.media ? null : 'A media post needs an image or video'
    case 'link':
      return has.link ? null : 'A link post needs a link'
    case 'question':
      return has.text ? null : 'A question needs text'
  }
  return has.text || has.attachment ? null : 'Add text or an attachment'
}

export function canPost(options: ForumOptions, actor: ForumActor) {
  if (!actor.send) return 'You cannot post here'
  if (actor.moderator) return null
  if (options.posting === 'moderators') return 'Only moderators can post here'
  if (options.posting === 'roles' && !actor.roles.some(id => options.post_roles.includes(id)))
    return 'Only some roles can post here'
  return null
}

export function tagProblem(
  tags: readonly string[],
  options: ForumOptions,
  actor: ForumActor,
  previous: readonly string[] = []
) {
  if (tags.length > FORUM_LIMIT.attached) return 'Too many tags'
  if (options.require_tag && !tags.length) return 'Pick at least one tag'
  if (new Set(tags).size !== tags.length) return 'Pick each tag once'
  if (tags.some(id => !options.tags.some(t => t.id === id))) return 'Unknown tag'
  if (
    !actor.moderator &&
    options.tags.some(t => t.mod && tags.includes(t.id) !== previous.includes(t.id))
  )
    return 'Only moderators can use this tag'
  return null
}

export function titleProblem(title: string) {
  const clean = cleanLabel(title)
  return !clean || clean !== title || Array.from(clean).length > FORUM_LIMIT.title
    ? 'Use a title of 1 to 150 characters on one line'
    : null
}

export function openingProblem(
  post: Opening,
  options: ForumOptions,
  actor: ForumActor,
  has: Needs
) {
  return (
    canPost(options, actor) ??
    titleProblem(post.title) ??
    tagProblem(post.tags, options, actor) ??
    typeProblem(post.ptype, options, actor, has)
  )
}

export function replyProblem(post: PostState, actor: ForumActor) {
  if (!actor.send) return 'You cannot reply here'
  if (actor.moderator) return null
  if (post.locked) return 'This post is locked'
  if (post.closed) return 'This post is closed'
  return null
}

export type PostChange =
  | { field: 'closed' | 'locked' | 'archived' | 'wiki'; value: boolean }
  | { field: 'pin' | 'faq'; value: number | null }
  | { field: 'answer'; value: string | null }
  | { field: 'title'; value: string }
  | { field: 'tags'; value: readonly string[] }
  | { field: 'ptype'; value: PostType }
  | { field: 'slow'; value: number }

export interface PostFacts {
  options: ForumOptions
  has: Needs
  replyInPost: (id: string) => boolean
}

const index = (value: number, max: number) =>
  Number.isSafeInteger(value) && value >= 0 && value <= max

// All fields of a single write are checked against the same previous state.
export function changeProblem(
  s: PostState,
  change: PostChange,
  actor: ForumActor,
  facts: PostFacts
) {
  const op = actor.id === s.author
  const mod = actor.moderator
  if (!actor.send || !(op || mod)) return 'You cannot change this post'
  switch (change.field) {
    case 'pin':
    case 'faq':
      if (!mod) return 'Only moderators can do that'
      return change.value === null ||
        index(change.value, change.field === 'pin' ? FORUM_LIMIT.pins - 1 : FORUM_LIMIT.faq - 1)
        ? null
        : 'Unknown position'
    case 'slow':
      if (!mod) return 'Only moderators can do that'
      return index(change.value, FORUM_LIMIT.slow) ? null : 'Invalid slow mode'
    case 'locked':
      return mod ? null : 'Only moderators can do that'
    case 'archived':
    case 'wiki':
      return null
    case 'answer':
      if (s.ptype !== 'question') return 'Only questions have answers'
      return change.value === null || facts.replyInPost(change.value)
        ? null
        : 'That reply is not in this post'
  }
  if (s.locked && !mod) return 'This post is locked'
  switch (change.field) {
    case 'closed':
      if (!!s.closed === change.value) return 'Nothing to change'
      if (!change.value && !mod && s.closed?.by !== s.author)
        return 'Only moderators can reopen this post'
      return null
    case 'title':
      return titleProblem(change.value)
    case 'ptype':
      return typeProblem(change.value, facts.options, actor, facts.has)
    case 'tags':
      return tagProblem(change.value, facts.options, actor, s.tags)
  }
}

export function applyChange(post: PostState, change: PostChange, by: string): PostState {
  switch (change.field) {
    case 'closed':
      return { ...post, closed: change.value ? { by } : null }
    case 'ptype':
      return {
        ...post,
        ptype: change.value,
        answer: change.value === 'question' ? post.answer : null,
      }
    default:
      return { ...post, [change.field]: change.value }
  }
}

export function withActivity(
  post: PostState,
  options: ForumOptions,
  activity: number,
  now: number
) {
  const idle = (delay: number) => delay > 0 && activity < now - delay
  return {
    ...post,
    archived: post.archived || idle(options.archive_after),
    closed:
      post.closed ??
      (post.ptype === 'question' && post.answer && idle(options.close_solved_after)
        ? { by: null }
        : null),
  }
}

// Shared moderator decisions for hosted and P2P channels. The server and the peer reducer use
// the same predicates so a list moderator has the same post and room powers on both transports.
export interface InstanceMember {
  username: string
  owner: boolean
  perms: number
  roles: number[]
}

export interface ModeratorListEntry {
  subject: string
  since?: number
}

const listedModerator = (m: InstanceMember, since: number, list: readonly ModeratorListEntry[]) =>
  list.some(
    entry =>
      (entry.subject === `u:${m.username}` && entry.since === since) ||
      m.roles.some(role => entry.subject === `r:${role}`)
  )

export const forumModerator = (
  m: InstanceMember,
  since: number,
  list: readonly ModeratorListEntry[]
) => m.owner || (m.perms & (1 | 2)) !== 0 || listedModerator(m, since, list)

export const roomModerator = (
  m: InstanceMember,
  since: number,
  list: readonly ModeratorListEntry[]
) => m.owner || (m.perms & (1 | 128)) !== 0 || listedModerator(m, since, list)

export interface P2pMember {
  owner: boolean
  serverBits: number
  channelBits: number
  overwriteManageMessages: boolean
}

export const p2pForumModerator = (m: P2pMember) =>
  m.owner || (m.serverBits & 1) !== 0 || (m.channelBits & 2) !== 0

export const p2pRoomModerator = (m: P2pMember) =>
  m.owner || (m.serverBits & (1 | 4)) !== 0 || m.overwriteManageMessages

export const postTags = (
  tags: readonly string[],
  authorModerator: boolean,
  options: Pick<ForumOptions, 'tags'>
) => {
  const known = new Map(options.tags.map(tag => [tag.id, tag.mod === true]))
  const out: string[] = []
  for (const id of tags) {
    if (out.includes(id) || !known.has(id)) continue
    if (known.get(id) && !authorModerator) continue
    out.push(id)
    if (out.length === FORUM_LIMIT.attached) break
  }
  return out
}

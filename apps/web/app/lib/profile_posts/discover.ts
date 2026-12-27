import type { AccountSession } from '../client/session'
import { hostedPage } from './hosted'
import type { PostPage } from './model'
import { savedPosts } from './reactions'
export { searchPosts } from './tags'

export async function bookmarks(
  account: AccountSession,
  before: string | null,
  signal: AbortSignal
): Promise<PostPage> {
  return hostedPage(await savedPosts(account, null, 'bookmark', before, signal))
}

export async function favourites(
  account: AccountSession,
  before: string | null,
  signal: AbortSignal
): Promise<PostPage> {
  return hostedPage(await savedPosts(account, null, 'favourite', before, signal))
}

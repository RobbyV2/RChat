import { chatScope, threadScope, type P2pState } from './store'
import { inForeground } from '../../platform/notifications'

// Whether something that arrives is seen as it comes, in a P2P conversation or a P2P server's
// channel: a thread reply in its open thread, anything else in the open conversation (`open`),
// while the reader follows that list at its bottom on a visible page.
export const watchedNow = (
  st: Pick<P2pState, 'thread'>,
  at: { room: string; ch?: string | null; thread?: string | null },
  open: boolean,
  following: (scope: string) => boolean,
  visible = inForeground()
): boolean => {
  if (!visible) return false
  const t = st.thread
  return at.thread
    ? !!t && t.room === at.room && t.root === at.thread && following(threadScope(t))
    : open && following(chatScope(at.room, at.ch))
}

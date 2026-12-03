import type { Cancel, Time } from './clock'

// What a screen reader hears of new messages: the first one as "Name: text" at once, and while
// it speaks (`gap` ms) later ones wait; then one waiting message is read the same way, or several
// as "3 new messages".
export const ANNOUNCE_GAP = 2000

export interface Announcer {
  push: (who: string, text: string) => void
  stop: () => void
}

export const announceLine = (who: string, text: string) => `${who}: ${text.trim() || 'Attachment'}`

export const createAnnouncer = (
  clock: Pick<Time, 'after'>,
  say: (line: string) => void,
  gap = ANNOUNCE_GAP
): Announcer => {
  let waiting: string[] = []
  let timer: Cancel | null = null
  const open = () => {
    timer = clock.after(gap, () => {
      timer = null
      if (!waiting.length) return
      say(waiting.length === 1 ? waiting[0] : `${waiting.length} new messages`)
      waiting = []
      open()
    })
  }
  return {
    push: (who, text) => {
      const line = announceLine(who, text)
      if (timer === null) {
        say(line)
        open()
      } else waiting.push(line)
    },
    stop: () => {
      timer?.()
      timer = null
      waiting = []
    },
  }
}

// A double-click on a message answers it (or edits your own), except over selected text or a
// control, link or media inside the row.
const INTERACTIVE =
  'a,button,input,textarea,select,video,audio,img,label,summary,[role="button"],[role="link"],[role="menuitem"],[contenteditable="true"],[data-toolbar]'

export const doubleClickSkips = (target: EventTarget | null, selected: string): boolean =>
  selected.trim() !== '' ||
  typeof Element === 'undefined' ||
  !(target instanceof Element) ||
  target.closest(INTERACTIVE) !== null

export type DoubleClickAct = 'edit' | 'reply' | null

export const doubleClickAct = (canEdit: boolean, canReply: boolean): DoubleClickAct =>
  canEdit ? 'edit' : canReply ? 'reply' : null

// What a message's toolbar shows under the device's choices: everything while Shift is held,
// only More when asked (and More is there), quick reactions when kept.
export const toolbarParts = (o: {
  moreOnly: boolean
  quickOn: boolean
  shift: boolean
  hasMore: boolean
}) => {
  const all = o.shift || !o.moreOnly || !o.hasMore
  return { all, quick: o.shift || (all && o.quickOn), extras: o.shift }
}

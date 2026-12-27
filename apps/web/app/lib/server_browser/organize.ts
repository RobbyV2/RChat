import type { HomeActor } from '../client/home_actors'
import { nameLabel, type NameView } from '../names'
import { cleanFolderName } from '../nav_layout'
import type { ServerCard } from '../place/server_cards'

type Destination = { label: string; apply(): void }

export interface Organizer {
  destinations: Destination[]
  rename?: (name: string) => void
}

// Every operation re-reads membership in the original account and identity.
// Reuse the sidebar's stores, including their normal sync and folder pruning.
export function organizer(
  actor: HomeActor,
  id: string,
  visible: () => readonly ServerCard[],
  view: NameView
): Organizer | undefined {
  if (view.streamer) return
  const all = visible()
  const current = all.find(c => c.id === id)
  if (!current) return
  const { account, peer } = actor
  const { folder } = current
  const row = () => visible().find(c => c.id === id)
  const hosted = account.store.getState
  const destinations: Destination[] = []
  const added = new Set<string>()
  if (folder) {
    destinations.push({
      label: 'Remove from folder',
      apply() {
        const now = row()
        if (!now || now.folder?.id !== folder.id) return
        if (peer) peer.p2pRail.move(id, now.target.at + 1)
        else hosted().moveServer(id, now.target.at + 1)
      },
    })
  }
  for (const card of all) {
    const into = card.folder
    if (!into || into.id === folder?.id || added.has(into.id)) continue
    added.add(into.id)
    destinations.push({
      label: 'Move to ' + (into.name ? view.mask(into.name) : 'Untitled folder'),
      apply() {
        if (!row() || !visible().some(c => c.folder?.id === into.id)) return
        if (peer) peer.p2pRail.addToFolder(id, into.id)
        else hosted().addToFolder(id, into.id)
      },
    })
  }
  for (const other of all) {
    if (other.id === id || other.folder) continue
    destinations.push({
      label: 'New folder with ' + nameLabel(other.name, { ...view, own: !!other.name.own }),
      apply() {
        if (!row() || !visible().some(c => c.id === other.id && !c.folder)) return
        if (peer) peer.p2pRail.merge(id, other.id)
        else hosted().mergeServers(id, other.id)
      },
    })
  }
  const rename = folder
    ? (name: string) => {
        if (row()?.folder?.id !== folder.id) return
        const clean = cleanFolderName(name) ?? ''
        if (peer) peer.p2pRail.rename(folder.id, clean)
        else hosted().renameFolder(folder.id, clean)
      }
    : undefined
  return destinations.length || rename ? { destinations, rename } : undefined
}

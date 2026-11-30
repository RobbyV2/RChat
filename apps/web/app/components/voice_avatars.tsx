import { labelList, labelWith, personName } from '../lib/names'
import type { ShownPerson } from '../lib/people'
import { AvatarStack } from './controls'
import { useNameLabels } from './name'
import { KeyAvatar } from './p2p/p2p_badge'
import { UserAvatar } from './user_avatar'

export function VoiceAvatars({
  people,
  peer,
  limit,
}: {
  people: readonly ShownPerson[]
  peer: boolean
  limit?: 3 | 4
}) {
  const say = useNameLabels()
  return (
    <AvatarStack
      people={people}
      limit={limit}
      keyOf={person => person.username}
      label={say.line(
        'People in voice',
        () => labelWith`${labelList(people.map(person => say(personName(person))))} in voice`
      )}
      picture={person =>
        peer ? <KeyAvatar person={person} size={20} /> : <UserAvatar person={person} size={20} />
      }
    />
  )
}

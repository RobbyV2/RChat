import { Volume2 } from 'lucide-react'
import { labelWith, unnamed } from '../lib/names'
import { channels as channelFeature, type Channels } from '../lib/place/channels'
import { featureAt, isUnsupported } from '../lib/place/feature'
import type { HostedServer, P2pRoom } from '../lib/place/place'
import { constant, derived } from '../lib/place/live'
import { useLive, useWatch } from '../lib/place/react'
import { useChannelCan } from '../lib/place/use_rights'
import { voice as voiceFeature, type Voice } from '../lib/place/voice'
import { VOICE_CHANNEL_FULL } from '../lib/voice_capacity'
import { ListRow } from './controls'
import { useNameLabels } from './name'
import { VoiceAvatars } from './voice_avatars'

type ProfileVoiceProps = { place: HostedServer | P2pRoom; who: string; close: () => void }

// Use the roster already visible in this server's channel list when opening a member's card.
export function ProfileVoice(props: ProfileVoiceProps) {
  const channels = featureAt(channelFeature, props.place)
  const voice = featureAt(voiceFeature, props.place)
  return isUnsupported(channels) || isUnsupported(voice) ? null : (
    <Activity {...props} channels={channels} voice={voice} />
  )
}

function Activity({
  place,
  who,
  close,
  channels,
  voice,
}: ProfileVoiceProps & { channels: Channels; voice: Voice }) {
  const list = useLive(channels.state)
  const { voices } = useLive(channels.ends)
  const say = useNameLabels()
  const roster = [...voices].find(([, people]) => people.some(person => person.username === who))
  const key = roster?.[0] ?? null
  const peer = place.kind === 'p2pRoom'
  const can = useChannelCan(place, key === null || peer ? key : Number(key))
  const full = useWatch(
    () => (key === null ? constant(false) : derived(voice.channel(key), s => s.capacityBlocked)),
    [voice, key]
  )
  if (!roster) return null
  const channel =
    list.uncategorized.find(c => c.key === key) ??
    list.categories.flatMap(group => group.channels).find(c => c.key === key)
  if (!channel) return null
  const people = new Map(roster[1].map(person => [person.username, person]))
  const name = say.covered(channel.name, 'a voice channel', list.ownPlace)
  const join = !channel.connected && can.connect
  const blocked = join && full
  return (
    <ListRow
      data-profile-voice
      icon={Volume2}
      name={
        blocked
          ? labelWith`Join ${name}. ${unnamed(VOICE_CHANNEL_FULL)}`
          : join
            ? labelWith`Join ${name}`
            : labelWith`Go to ${name}`
      }
      label={say.line('In voice', () => labelWith`In #${name}`)}
      description={blocked ? VOICE_CHANNEL_FULL : join ? 'Join voice' : 'Go to channel'}
      aria-disabled={blocked || undefined}
      trailing={<VoiceAvatars people={[...people.values()]} peer={peer} limit={4} />}
      onClick={() => {
        if (blocked) return
        close()
        if (join) voice.enter(channel.key)
        else channels.open(channel.key)
      }}
    />
  )
}

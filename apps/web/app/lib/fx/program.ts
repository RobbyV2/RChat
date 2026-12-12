// Only known effects, season data and a checked reaction glyph can reach the painter.
import { looksLikeEmoji } from '../emoji'
import type { EffectId } from './cues'
import { CONFETTI_COLORS, effectSpec, type EffectSpec } from './particles'
import { rainPlan, SEASONS, type ActiveSeason, type Hemisphere, type SeasonId } from './seasons'

export const EMPTY_AREAS = [
  'channel_empty',
  'no_view',
  'home',
  'caught_up',
  'search_empty',
  'p2p_empty',
] as const
export type EmptyArea = (typeof EMPTY_AREAS)[number]
export type Area = EmptyArea | 'list' | 'dialog' | 'preview'
export type Box = Pick<DOMRectReadOnly, 'left' | 'top' | 'width' | 'height'>
export type Target = () => Box | null

export interface Today {
  day: number
  hemisphere: Hemisphere
  active: ActiveSeason[]
  excluded: ReadonlySet<SeasonId>
}

export type FxRequest = { kind: 'seasons'; effect: 'today' } | FxPlay
export type FxPlay =
  | { kind: 'seasons'; effect: 'midnight' }
  | { kind: 'messages'; effect: EffectId; target: Target }
  | { kind: 'reactions'; emoji: string; target: Target }
  | {
      kind: 'moments'
      effect: 'confetti' | 'balloons' | 'fireworks' | 'hearts' | 'sparkles'
      target?: Target
    }
  | { kind: 'eggs'; effect: 'digital' | 'fireworks' }
  | { kind: 'manual'; effect: 'rain' | 'snow' | 'party' | 'preview' }

export const emptyArea = (area: Area): area is EmptyArea =>
  area !== 'list' && area !== 'dialog' && area !== 'preview'

export const canRain = (area: Area, box: Box, visible: number) =>
  emptyArea(area) && box.width >= 320 && box.height >= 200 && visible >= 0.6

// The client coordinates of the visible part of a row or chip, clipped to its own list.
export function burstAt(host: Box, box: Box | null, edge = false) {
  if (!box) return null
  const x = Math.max(0, box.left - host.left)
  const y = Math.max(0, box.top - host.top)
  const end = Math.min(host.width, box.left + box.width - host.left)
  const bottom = Math.min(host.height, box.top + box.height - host.top)
  if (!(x < end && y < bottom)) return null
  return { x: edge ? x : (x + end) / 2, y: (y + bottom) / 2 }
}

const seasonSpec = (today: Today, fallback: boolean) => {
  const season = rainPlan(today.active)
  if (!season && !fallback) return null
  return effectSpec('season_rain', { season: season ?? undefined })
}

// A greeting can name a celebration outside its calendar window. Both the account
// and the instance must allow that celebration, even on an explicit replay.
function messageSpec(id: EffectId, today: Today, origin: { x: number; y: number }) {
  if (id === 'season_rain') return seasonSpec(today, true)
  const named = SEASONS.find(season => id === `season:${season.id}`)
  if (!named) return effectSpec(id, { origin })
  if (today.excluded.has(named.id)) return null
  const year = new Date(today.day * 86_400_000).getUTCFullYear()
  return effectSpec(id, {
    season: {
      motion: named.motion,
      glyphs: named.glyphs(today.hemisphere, year),
      dots: named.dots ?? [],
    },
  })
}

export function program(area: Area, box: Box, request: FxRequest, today: Today): EffectSpec | null {
  if (area === 'preview')
    return request.kind === 'manual' && request.effect === 'preview'
      ? seasonSpec(today, true)
      : null
  if (area === 'dialog' && request.kind !== 'moments') return null
  if (area === 'no_view' || area === 'search_empty') {
    if (request.kind !== 'seasons' && request.kind !== 'manual') return null
  }
  switch (request.kind) {
    case 'seasons':
      if (request.effect === 'today') return emptyArea(area) ? seasonSpec(today, false) : null
      return today.active.some(a => a.season.id === 'new_year') ? effectSpec('fireworks', {}) : null
    case 'reactions': {
      if (area !== 'list' || !looksLikeEmoji(request.emoji)) return null
      const origin = burstAt(box, request.target())
      if (!origin) return null
      return { ...effectSpec('confetti', { origin }), glyphs: [request.emoji, request.emoji] }
    }
    case 'messages': {
      if (area !== 'list') return null
      const origin = burstAt(box, request.target(), true)
      return origin && messageSpec(request.effect, today, origin)
    }
    case 'moments': {
      const origin = request.target && burstAt(box, request.target())
      if (origin === null) return null
      if (request.effect === 'hearts')
        return { shape: 'burst', motion: 'burst', glyphs: ['💕', '💗'], origin }
      if (request.effect === 'sparkles')
        return { shape: 'burst', motion: 'burst', glyphs: ['✨', '⭐'], origin }
      return effectSpec(request.effect, { origin })
    }
    case 'eggs':
      return request.effect === 'digital'
        ? {
            shape: 'rain',
            motion: 'fall',
            glyphs: [...'ネコシツユイロハ0179'],
            ink: 'digital',
            size: 16,
          }
        : effectSpec('fireworks', {})
    case 'manual':
      if (request.effect === 'preview') return null
      if (request.effect === 'rain') return seasonSpec(today, true)
      if (request.effect === 'snow') return effectSpec('snow', {})
      return { shape: 'rain', motion: 'fall', glyphs: ['🎉', '🎊'], dots: CONFETTI_COLORS }
  }
}

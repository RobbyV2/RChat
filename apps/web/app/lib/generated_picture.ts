import { builtIn, type AvatarFacts, type AvatarMode } from './avatar_setting'
import { validColor } from './hex_color'
import { IDENTICON_DEFAULT_BG, identiconSvg } from './identicon'
import type { OriginalPicture } from './original_picture'
import { profileBannerSvg } from './profile_banner'

// Make one PNG on demand. Both the viewer and the platform get the full artwork, independent
// of the rounded thumbnail, its CSS crop and the screen's pixel density.
async function png(svg: string): Promise<Blob> {
  const image = new Image()
  image.src = 'data:image/svg+xml;utf8,' + encodeURIComponent(svg)
  await image.decode()
  const canvas = document.createElement('canvas')
  canvas.width = image.naturalWidth
  canvas.height = image.naturalHeight
  const context = canvas.getContext('2d')
  if (!context) throw new Error('Cannot draw the picture')
  context.drawImage(image, 0, 0)
  return new Promise((resolve, reject) =>
    canvas.toBlob(
      blob => (blob ? resolve(blob) : reject(new Error('Cannot encode the picture'))),
      'image/png'
    )
  )
}

type Theme = keyof typeof IDENTICON_DEFAULT_BG

const themeColor = (token: string, fallback: string) => {
  const value =
    typeof document !== 'undefined'
      ? getComputedStyle(document.documentElement)
          .getPropertyValue('--color-' + token)
          .trim()
      : null
  return validColor(value) ? value : fallback
}

// Use the same identicon contrast and forced avatar mode as the thumbnail. Only validated
// colors and locally generated marks enter the SVG. No name or key is printed into the file.
export function avatarSvg(person: AvatarFacts, mode: AvatarMode, theme: Theme, peer: boolean) {
  const { kind, color } = builtIn(person, mode)
  const shade = validColor(color) ? color.toLowerCase() : null
  const surface = themeColor('surface-container-highest', IDENTICON_DEFAULT_BG[theme])
  const disc = kind === 'color' && (!peer || shade)
  const background = shade ?? (disc ? themeColor('avatar', '#9e9e9e') : surface)
  const mark = !disc
    ? identiconSvg(person.username, shade)
    : peer
      ? `<circle cx="77" cy="77" r="23" fill="${surface}"/><svg x="54" y="54" width="46" height="46">${identiconSvg(person.username, null)}</svg>`
      : `<svg x="20" y="20" width="60" height="60" viewBox="0 0 24 24" fill="none" stroke="${themeColor('on-avatar', '#ffffff')}" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="M19 21v-2a4 4 0 0 0-4-4H9a4 4 0 0 0-4 4v2"/><circle cx="12" cy="7" r="4"/></svg>`
  return `<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 100 100"><rect width="100" height="100" fill="${background}"/>${mark}</svg>`
}

export function generatedAvatar(
  person: AvatarFacts,
  mode: AvatarMode,
  theme: Theme,
  peer = false
): OriginalPicture {
  return {
    key: JSON.stringify([
      'avatar',
      person.username,
      person.avatar_kind,
      person.avatar_color,
      mode,
      theme,
      peer,
    ]),
    animated: false,
    read: () => png(avatarSvg(person, mode, theme, peer)),
  }
}

export function generatedBanner(seed: string, background: string): OriginalPicture {
  return {
    key: JSON.stringify(['banner', seed, background]),
    animated: false,
    read: () => png(profileBannerSvg(seed, background)),
  }
}

import { renderToStaticMarkup } from 'react-dom/server'
import { RetroButton } from '../../components/fx/retro_button'
import type { ButtonStyle, RetroButton as Design } from '../fx/retro_buttons'

// Render the production markup in every gallery style.
export const buttonHtml = (button: Design, style: ButtonStyle = button.style) =>
  renderToStaticMarkup(<RetroButton button={{ ...button, style }} />)

// The same control carries both its accessible name and its hover description.
export const controlHasTip = (html: string, label: string, tip = label) =>
  (html.match(/<(?:button|a)\b[^>]*>/g) ?? []).some(
    tag =>
      tag.includes(` aria-label="${label}"`) &&
      tag.includes(` data-tooltip="${tip}"`) &&
      !tag.includes(' title=')
  )

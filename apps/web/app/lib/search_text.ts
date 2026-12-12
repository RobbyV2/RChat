// Human label matching only. Identifiers and permissions keep their exact spelling.
export const fold = (text: string) => text.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase()

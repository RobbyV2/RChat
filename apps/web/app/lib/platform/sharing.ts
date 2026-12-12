// Clipboard, the system share sheet and saving/opening small text files, behind one interface so
// native shells (Tauri, Android, iOS) can plug in their own adapter. The web one is in
// `web_sharing.ts`.

export interface ShareData {
  title?: string
  text?: string
  url?: string
}

export type ShareResult = 'shared' | 'cancelled' | 'failed'

export interface FileSink {
  write(chunk: Uint8Array): Promise<void>
  close(): Promise<void>
  abort(): Promise<void>
}

export interface Sharing {
  // Null when the destination picker was cancelled.
  saveStream?: (name: string, mime: string) => Promise<FileSink | null>
  // Resolves false when the platform refused (no permission, insecure context).
  copyText: (text: string) => Promise<boolean>
  // A standard PNG for every receiver. For a profile picture also supply the original bytes
  // to receivers that accept rich images, including the animation when one was selected.
  copyImage: (
    image: Blob | HTMLImageElement | Promise<Blob>,
    original?: 'still' | 'animated'
  ) => Promise<boolean>
  canCopyImage: () => boolean
  // Opens an image the page shows (`src`) on its own, outside the app's page;
  // `canOpenOriginal` says whether that address opens here.
  canOpenOriginal: (src: string) => boolean
  openOriginal: (src: string) => void
  canShare: () => boolean
  share: (data: ShareData) => Promise<ShareResult>
  // Offers `text` as a file download / save dialog; false when the platform can't.
  saveFile: (name: string, text: string, mime: string) => boolean
  // Offers a received file for download / save under `name`, never opening it; false when the
  // platform can't.
  saveBlob: (name: string, blob: Blob) => boolean
  // Lets the user pick a text file; null when cancelled, unreadable or over `maxBytes` (then
  // `tooLarge` runs, where the platform can tell).
  openFile: (accept: string, maxBytes: number, tooLarge?: () => void) => Promise<string | null>
  // Lets the user pick a file of any size, read later as a stream; null when cancelled.
  openBlob: (accept: string) => Promise<Blob | null>
  canPrint: () => boolean
  // Opens the print dialog for a self-contained HTML document; false when the platform can't.
  print: (html: string) => Promise<boolean>
}

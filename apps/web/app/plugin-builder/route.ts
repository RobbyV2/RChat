// A route handler deliberately bypasses the app layout, account bridges and service UI.
// Only this temporary tab has cross-origin isolation. Static shells without these headers
// are refused by the capability check inside the builder.
export const dynamic = 'force-static'

export function GET() {
  return new Response(
    `<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>Rust plugin builder · RChat</title>
<link rel="icon" href="data:,">
<main><h1>Rust plugin builder</h1>
<p id="status" role="status">Waiting for the source from RChat…</p>
<button type="button" id="cancel">Cancel build</button></main>
<script type="module" src="/plugin-rust/bridge.js"></script></html>`,
    {
      headers: {
        'Content-Type': 'text/html; charset=utf-8',
        'Cross-Origin-Opener-Policy': 'same-origin',
        'Cross-Origin-Embedder-Policy': 'require-corp',
        'Referrer-Policy': 'no-referrer',
        'Content-Security-Policy':
          "default-src 'none'; img-src data:; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
      },
    }
  )
}

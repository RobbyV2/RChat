use super::*;
use crate::plugin::runtime::FUEL;

fn call(worker: &[u8], input: Option<&str>, fuel: &mut u64) -> Result<Option<String>> {
    let data = json!({"ok": {
        "hash": "package-hash",
        "plugin": {"id": "example-plugin"},
        "input": input
    }});
    run(
        worker,
        Zeroizing::new(serde_json::to_vec(&data).unwrap()),
        fuel,
        input.is_some(),
    )
}

fn dispatch(worker: &str, text: &str) -> Result<Option<String>> {
    let mut fuel = FUEL;
    call(worker.as_bytes(), Some(text), &mut fuel)
}

#[test]
fn activates_a_fresh_worker_and_awaits_the_reply() {
    let source = r#"
        let count = 0
        export default {
            async activate({plugin}) {
                if (plugin.id !== 'example-plugin') throw Error()
                count = await Promise.resolve(count + 1)
            },
            async onMessage(text) { return count + ':' + text.toUpperCase() }
        }
    "#;
    let mut fuel = FUEL;
    assert_eq!(call(source.as_bytes(), None, &mut fuel), Ok(None));
    assert!(fuel > 0 && fuel < FUEL);
    let text = "ß 🦀 \n ' \" ); throw Error(); //";
    for _ in 0..2 {
        assert_eq!(
            dispatch(source, text),
            Ok(Some(format!("1:{}", text.to_uppercase())))
        );
    }
}

#[test]
fn port_speaks_v1_envelopes_and_preserves_utf8() {
    let source = r#"
        self.addEventListener('message', ({data: {type, version, plugin, port}}) => {
            if (type !== 'rchat-port' || version !== 1 || plugin.hash !== 'package-hash') throw Error()
            port.onmessage = async ({data}) => {
                const view = new DataView(data.buffer)
                const decoder = new TextDecoder()
                if (decoder.decode(data.slice(12, 23)) !== 'cli.message') throw Error()
                const text = JSON.parse(decoder.decode(data.slice(23)))
                const encoder = new TextEncoder()
                const body = encoder.encode(JSON.stringify({ok:true, value:text + '!'}))
                const out = new Uint8Array(17 + body.length)
                out.set([1, 5])
                const header = new DataView(out.buffer)
                header.setUint32(2, view.getUint32(2))
                header.setUint32(6, body.length)
                out.set(encoder.encode('reply'), 12)
                out.set(body, 17)
                port.postMessage(out, [out.buffer])
            }
            port.start()
        })
    "#;
    assert_eq!(dispatch(source, "🦀"), Ok(Some("🦀!".into())));
}

#[test]
fn no_host_apis_or_module_loader() {
    let source = r#"
        export function onMessage(text, context) {
            if (Object.keys(context).join(',') !== 'plugin') throw Error()
            for (const key of ['host', 'log', 'process', 'require', 'Deno', 'Bun', 'os',
                'fetch', 'WebSocket', 'XMLHttpRequest', 'WebAssembly', 'importScripts',
                'Worker', 'indexedDB', 'localStorage', 'console', 'navigator']) {
                if (globalThis[key] !== undefined) throw Error()
            }
            return 'isolated'
        }
    "#;
    assert_eq!(dispatch(source, "x"), Ok(Some("isolated".into())));
    for worker in [
        "import 'node:fs'; export function onMessage() { return 'loaded' }",
        "export function onMessage() { return process.env.HOME }",
        "export function onMessage() { return fetch('https://example.invalid/') }",
        "export async function onMessage() { await import('node:fs'); return 'loaded' }",
        "export function onMessage() { return {ok:true} }",
        "globalThis.onmessage = ({data}) => data.port.postMessage('unrequested')",
        "onmessage = ({data:{port}}) => { port.onmessage = () => port.postMessage(new Uint8Array(17)) }",
        "export function activate() { throw Error('untrusted failure') }",
        "export default {}",
    ] {
        assert_eq!(dispatch(worker, "x"), Err(Exit::Refused), "{worker}");
    }
}

#[test]
fn fuel_covers_startup_dispatch_and_promise_jobs() {
    for worker in [
        "while(true) {}",
        "export function onMessage() { for(;;){} }",
        "export async function activate() { for(;;) await 0 }",
    ] {
        assert_eq!(dispatch(worker, "x"), Err(Exit::Limit), "{worker}");
    }
    let mut fuel = 1;
    assert_eq!(
        call(b"export function activate() {}", None, &mut fuel),
        Err(Exit::Limit)
    );
}

#[test]
fn memory_growth_and_oversize_replies_are_bounded() {
    for worker in [
        "export function onMessage() { new ArrayBuffer(128 * 1024 * 1024); return 'allocated' }",
        "export function onMessage() { return 'a'.repeat(131073) }",
    ] {
        assert!(matches!(
            dispatch(worker, "x"),
            Err(Exit::Limit | Exit::Refused)
        ));
    }
    let mut fuel = FUEL;
    for source in [b"\xff".as_slice(), b"export function activate() {}\0"] {
        assert_eq!(call(source, None, &mut fuel), Err(Exit::Refused));
        assert_eq!(fuel, FUEL);
    }
}

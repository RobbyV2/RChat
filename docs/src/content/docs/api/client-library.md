---
title: Client library
description: Use RChat from Python or Rust to read your account, listen for new messages and run a command on your own posts.
sidebar:
  order: 3
---

Both clients use the same Rust code for connections, proof of work, message limits and retries. Build them from a checkout of the RChat repository. The Python package is distributed with the source.

## Choose an account and a server

[Create a personal token](/docs/api/self-bots/) for the script. For the command examples choose write access, the `account`, `realtime`, `messages.read` and `messages.send` permissions, and access to a server you have joined. The account also needs permission to post in the channel.

Set `RCHAT_URL` to the instance origin, such as `https://chat.example.com`, and `RCHAT_SERVER_NAME` to that server's short name. Load `RCHAT_TOKEN` from your secret manager. Keep the token out of source files and command history.

## Python

From the checkout root run `just py` with stable Rust, Python 3.10 or newer and either uv or Python's venv and pip installed. On Windows, install the C++ build tools, CMake and NASM. The command installs the local wheel into a virtual environment and prints its Python executable. Run it again after changing the client.

```sh
~/.build/rchat/python/venv/bin/python crates/client-py/examples/commands.py
```

On Windows use `~\.build\rchat\python\venv\Scripts\python.exe` in PowerShell. After the script prints your username, post `!echo "hello there" now` from that account. The script edits the post to read `hello there now`.

```python
import os
import rchat

client = rchat.Client(os.environ["RCHAT_URL"], token=os.environ["RCHAT_TOKEN"])
client.subscribe(os.environ["RCHAT_SERVER_NAME"])

@client.event
async def on_ready() -> None:
    me = await client.api.call("me")
    print(f"Ready as {me['username']}")

@client.command()
async def echo(ctx: rchat.Context, *words: str) -> None:
    if words:
        await ctx.edit(" ".join(words))

client.run()
```

Set `prefix=` when creating the client to change the default `!` or pass an empty string to disable commands. Commands only run on live posts you authored. Forwarded posts and messages recovered after a disconnect cannot trigger them.

### Use an existing asyncio loop

Register handlers before entering `async with client`. It starts the gateway if there are handlers and stops it on exit. With no handlers the client can make requests without starting the gateway. For a foreground listener use `await client.start()` and stop it with `await client.close()`.

```python
async def latest(client: rchat.Client, server: str, channel_name: str) -> None:
    async with client:
        place = await client.server(server)
        channel = next(c for c in place.channels if c.name == channel_name)
        for message in await channel.history():
            print(message.id, message.author.username)
```

Use `await client.dm(username)` for a direct conversation. Each place has channels and a `members()` method that returns a page of members and an optional next cursor. Use `await channel.send(text)` to post. A message can `reply`, `edit`, `react`, `unreact`, start a `thread` or fetch its `replies`.

### Sign in with a password

Create a client without a token and call `await client.sign_in(username, password)`. Supply an async `second_factor` callback if needed. It receives a list of available methods after the server accepts the password. Return `(code, False)` for an authenticator code, `(code, True)` for a recovery code or `None` to cancel.

Sessions are held in memory by default. To reuse one, pass a private `data_dir` to the constructor and call `await client.save_session()` after sign-in. A new client with the same origin and directory can call `await client.restore_session()`. It returns a boolean. Protect both the session and key files in that directory. Use `await client.sign_out()` to revoke the session and remove its saved copy.

## Rust

From the checkout root run `cargo run --locked -p rchat-client --example commands`. After it prints `Ready`, post `!echo welcome` from the same account. The Rust example replies with `Echo: welcome`. Stop the other example before trying this one.

In an existing Tokio project, run `cargo add --path /path/to/RChat/crates/client`. The following function uses the generated account operation and subscribes to one server.

```rust
use rchat_client::{Client, Commands, EventHandler, Result, Secret, Subscriptions};

async fn listen(
    origin: String,
    token: String,
    server: String,
    handler: &mut impl EventHandler,
) -> Result<()> {
    let client = Client::builder(origin).token(Secret::new(token)).build()?;
    let _profile = client.api().me().send().await?.value;
    let mut events = client.events(Subscriptions::default().subscribe(server)).await?;
    events.run(handler, &Commands::new("!")).await;
    Ok(())
}
```

Implement `on_message` and `on_command` on your `EventHandler`. The command receives a `Context` with the name, parsed arguments and original message. See `crates/client/examples/commands.rs` for a complete handler. For password sign-in, build without a token and use `client.sign_in(username, Secret::new(password), callback).await?`. Use the returned `SignedIn.client` for subsequent requests. The callback receives the available methods and returns a future yielding an optional `SecondFactor`.

### Encrypted direct messages

Enable the `e2ee` feature of `rchat-client`. Set a private `data_dir` on the client builder and sign in with a session. Personal tokens cannot register devices. Keep the directory private because it holds both the device records and their key.

Call `client.encryption("Notebook", None).await?` to open your device. To set up the account's first device, pass `Some(confirmation)` with the sign-in proof in an `api::ReAuthBody`. For another device, show the code or QR payload from `device.approval()` only to someone signed in to your account on an approved device. Keep it out of logs. Check `device.ready().await?` after approval.

Use the same signed-in client for the conversation and device. With a ready device, `client.dm("sam").await?.send_encrypted(&device, "hello").await?` sends an encrypted message. Call `message.decrypt(&device).await?` to read one. Both operations return an error if the device loses access. Call `device.close().await` before reopening the same directory.

## Peer identities

Choose a private data directory and sign in to the instance that provides signaling. Each identity has a slot under the account's directory. Supply the local interface address you are willing to share with the peer. The native client refuses a configured HTTP proxy because it cannot carry WebRTC over that route. Leave `allowed_relays` empty unless you have approved extra relay hosts.

Create a device once with `await client.create_identity("Notebook", interface=address, slot="notes")`. Save the directory and share only its public `identity.card` with the other person. After both people add one another's contact codes, either can dial the direct conversation. On later runs open the same slot.

```python
async def exchange(client: rchat.Client, address: str, contact_code: str) -> None:
    identity = await client.open_identity(interface=address, slot="notes")
    async with client:
        dm = await identity.add_contact(contact_code)
        await identity.connect(dm.id)
        message = await dm.channels[0].send("Hello")
        await message.react("👍")
        await dm.channels[0].send_file("Notes", "notes.txt", b"Page one")
```

Use `await identity.join(invitation)` with a private server invitation. The result is a place with the text channels you can see. Read the next page of members with `await place.members(cursor)` until the cursor is `None`. Reopen a saved place with `await identity.room(place_id)`. A peer message has a signed string ID. Use `message.before` for paging through history. Sending requires a connected recipient. Keep the identity open while the contact downloads a file.

Create or open the identity before starting the event loop. The client calls `on_peer_raw` with a signed envelope and `on_message` with the typed message. Only new, locally authored posts can run commands. For a script that uses no gateway handlers, `await identity.next()` returns a pair containing the envelope and an optional message. It returns `None` on shutdown.

In Rust enable the `p2p` feature of `rchat-client` and set a data directory on the client builder. Use `PeerOptions::new("notes", address)` with `Identity::create` or `Identity::open`. Call `events.with_identity(&identity)` to include peer events in a gateway handler, or use `identity.events()` for a separate stream. Use `Message::peer_raw()` for the signed envelope and `Message::raw()` for an instance message.

### Move an identity

Use `await identity.export(passphrase)` to create an encrypted P2P transfer section. The export excludes file bytes. Import it into a new slot with `await client.import_identity(section, passphrase, interface=address, slot="new")`. For a transfer already received over a verified pairing channel, `await client.pair_identity(dump, interface=address, slot="new")` takes the compressed private dump. The destination keeps the identity and signs with a new device key. Stop using the old device after moving. Keep pairing data, passphrases and the device directory private.

## Events and raw operations

The gateway delivers [realtime events](/docs/api/realtime/) to `on_raw` before the specific handler, such as `on_message`, `on_message_edit` or `on_reaction_add`. Command handling comes last. A failed handler reaches `on_error`, and dispatch continues. Handle errors without printing message contents, response bodies or credentials.

To recover messages after a reconnect, select a channel with `client.watch(server, channel_id, after=last_id)` before starting Python, or use `Subscriptions::default().watch(server, channel_id, last_id)` in Rust. Recovered messages have `catch_up` set. The client then calls `on_resumed` with the length of the gap.

Use operation IDs from the [REST API](/docs/api/rest/) for lower-level requests. In Python, `await client.api.call("get_server", path={"name": server})` returns a dictionary. Pass `query=` for query parameters, `body=` for JSON and `raw=True` to receive bytes. Iterate `client.api.pages("list_members", path={"name": server})` with `async for`. An `rchat.ApiError` carries the HTTP status and structured refusal when available.

Rust exposes typed operations such as `client.api().get_server(server).send().await?`. Paged operations also have a `pages()` stream. For a dynamic operation ID, `client.api().call` accepts path values, a query object and a `RawBody`, then `send()` returns bytes and an optional next cursor.

import asyncio
import json
import os
import secrets
import sys
from pathlib import Path

import pyotp
import pytest
import rchat
from conftest import DEBUG, EXE, ROOT


async def register(site, username):
    password = secrets.token_urlsafe(32)
    reply = await rchat.Client(site).api.call(
        "register",
        body={"username": username, "password": password, "avatar_kind": "identicon"},
    )
    return password, rchat.Client(site, token=reply["token"])


async def test_sign_in_and_restore(site, tmp_path):
    password, _ = await register(site, "librarian")
    client = rchat.Client(site, data_dir=tmp_path)
    assert not await client.restore_session()
    me = await client.sign_in("librarian", password)
    assert me["username"] == "librarian"
    assert json.loads(await client.api.call("me", raw=True))["username"] == "librarian"
    await client.save_session()
    async with rchat.Client(site, data_dir=tmp_path) as restored:
        assert await restored.restore_session()
        assert (await restored.api.call("me"))["username"] == "librarian"
        await restored.sign_out()
    assert not await rchat.Client(site, data_dir=tmp_path).restore_session()
    with pytest.raises(rchat.ApiError) as denied:
        await client.api.call("me")
    assert denied.value.status == 401 and denied.value.body["error"]
    assert password not in str(denied.value)
    with pytest.raises(rchat.ApiError) as invalid:
        await client.api.call("me", headers={"Host": "wrong.example"})
    assert invalid.value.status is None


async def test_events_places_and_commands(site, caplog):
    _, owner = await register(site, "composer")
    _, other = await register(site, "listener")
    await owner.api.call(
        "create_server", body={"name": "recital", "join": "name", "channels": "text"}
    )
    await other.api.call("join_server", path={"name": "recital"}, body={})
    place = await owner.server("recital")
    assert place.kind == "server" and place.id == "recital"
    channel = place.channels[0]
    assert channel.place.id == place.id
    members, cursor = await place.members()
    assert cursor is None
    assert {m.author.username for m in members} == {"composer", "listener"}
    pages = [
        page
        async for page in owner.api.pages(
            "list_members", path={"name": "recital"}, query={"limit": 1}
        )
    ]
    assert [len(page) for page in pages] == [1, 1]
    owner.watch(place.id, channel.id)
    ready = asyncio.Event()
    edited = asyncio.Event()
    events = []
    secret = secrets.token_hex(8)
    loop = asyncio.get_running_loop()

    @owner.event
    async def on_ready():
        assert asyncio.get_running_loop() is loop
        ready.set()

    @owner.event
    async def on_raw(event):
        if event["type"] == "message":
            events.append(("raw", event["message"]["content"]))

    @owner.event
    async def on_message(message):
        assert message.place.id == "recital" and not message.catch_up
        assert message.raw["content"] == message.content
        events.append(("message", message.author.username))
        if message.author.username == "composer":
            raise ValueError(secret)

    @owner.event
    async def on_error(error):
        events.append(("error", type(error).__name__))

    @owner.event
    async def on_message_edit(event):
        assert event["type"] == "message_updated"
        edited.set()

    @owner.command()
    async def echo(ctx, *args):
        assert list(args) == ctx.args
        events.append((ctx.name, args))
        await ctx.edit(" ".join(args))

    async with owner:
        await asyncio.wait_for(ready.wait(), timeout=10)
        await (await other.server("recital")).channels[0].send("!echo ignore")
        sent = await channel.send('!echo "hello there" now')
        await asyncio.wait_for(edited.wait(), timeout=10)
    assert events == [
        ("raw", "!echo ignore"),
        ("message", "listener"),
        ("raw", '!echo "hello there" now'),
        ("message", "composer"),
        ("error", "ValueError"),
        ("echo", ("hello there", "now")),
    ]
    assert "ValueError" in caplog.text and secret not in caplog.text
    history = await channel.history()
    assert any(m.id == sent.id and m.content == "hello there now" for m in history)
    reply = await sent.reply("Reply")
    await reply.react("👍")
    await reply.unreact("👍")
    await reply.delete()
    await sent.thread("Side conversation")
    assert any(m.content == "Side conversation" for m in await sent.replies())
    dm = await owner.dm("listener")
    assert dm.kind == "dm"
    post = await dm.channels[0].send("Hi")
    assert post.author.username == "composer"
    assert any(m.id == post.id for m in await dm.channels[0].history())


async def test_examples_with_personal_token(site):
    password, account = await register(site, "poet")
    await account.api.call("create_server", body={"name": "verse", "channels": "text"})
    channel = (await account.server("verse")).channels[0]
    issued = await account.api.call(
        "create_token",
        body={
            "name": "examples",
            "days": 1,
            "level": "write",
            "scopes": ["account", "realtime", "messages.read", "messages.send"],
            "servers": ["verse"],
            "reauth": {"password": password},
        },
    )
    token = issued["secret"]
    reader = rchat.Client(site, token=token)
    assert (await reader.api.call("me"))["username"] == "poet"
    await reader.api.call("instance")
    env = dict(os.environ, RCHAT_URL=site, RCHAT_TOKEN=token, RCHAT_SERVER_NAME="verse")
    for program, expected in [
        ([DEBUG / "examples" / f"commands{EXE}"], "Echo: welcome"),
        (
            [sys.executable, ROOT / "crates/client-py/examples/commands.py"],
            "hello world",
        ),
    ]:
        proc = await asyncio.create_subprocess_exec(
            *program, env=env, stdout=asyncio.subprocess.PIPE
        )
        try:
            line = await asyncio.wait_for(proc.stdout.readline(), timeout=15)
            assert line.startswith(b"Ready")
            text = (
                "!echo welcome" if expected.startswith("Echo:") else "!echo hello world"
            )
            await channel.send(text)
            for _ in range(100):
                if any(m.content == expected for m in await channel.history()):
                    break
                await asyncio.sleep(0.1)
            else:
                pytest.fail("The example did not handle the command")
        finally:
            if proc.returncode is None:
                proc.terminate()
            await asyncio.wait_for(proc.wait(), timeout=10)


async def test_two_factor_callback_runs_on_caller_loop(site):
    password, owner = await register(site, "pianist")
    enrollment = await owner.api.call(
        "two_factor_begin", body={"reauth": {"password": password}}
    )
    codes = await owner.api.call(
        "two_factor_confirm",
        body={
            "enrolment": enrollment["enrolment"],
            "code": pyotp.parse_uri(enrollment["uri"]).now(),
            "sign_out_others": False,
        },
    )
    loop = asyncio.get_running_loop()

    async def second_factor(methods):
        assert asyncio.get_running_loop() is loop
        assert "recovery_code" in methods
        return codes["recovery_codes"][0], True

    client = rchat.Client(site)
    me = await client.sign_in("pianist", password, second_factor=second_factor)
    assert me["username"] == "pianist"
    await client.sign_out()


def test_installed_types_match_sources():
    installed = Path(rchat.__file__).parent
    source = ROOT / "crates/client-py/python/rchat"
    for name in ("py.typed", "__init__.pyi", "_native.pyi", "_api.pyi", "api.pyi"):
        assert (installed / name).read_text(encoding="utf-8") == (
            source / name
        ).read_text(encoding="utf-8")


async def test_close_from_outside_and_from_handler(site):
    _, client = await register(site, "conductor")
    ready = asyncio.Event()

    @client.event
    async def on_ready():
        if ready.is_set():
            await client.close()
        else:
            ready.set()

    first = asyncio.create_task(client.start())
    try:
        await asyncio.wait_for(ready.wait(), timeout=10)
        with pytest.raises(RuntimeError):
            await client.start()
    finally:
        await client.close()
    await asyncio.wait_for(first, timeout=10)

    await asyncio.wait_for(client.start(), timeout=10)

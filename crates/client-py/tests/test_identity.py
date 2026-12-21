"""Exercise the native peer runtime against the instance's own signaling service."""

import asyncio
import base64
import json
import secrets
import zlib
from urllib.parse import urlsplit

import pytest
import rchat
from conftest import ROOT

LOCAL = "127.0.0.1"


async def account(site, username, data_dir):
    password = secrets.token_urlsafe(32)
    await rchat.Client(site).api.call(
        "register",
        body={
            "username": username,
            "password": password,
            "avatar_kind": "identicon",
        },
    )
    client = rchat.Client(site, data_dir=data_dir)
    await client.sign_in(username, password)
    return client


async def receive(peer, kind):
    async def read():
        while True:
            item = await peer.next()
            assert item is not None
            wire, message = item
            if wire["ev"]["type"] == kind:
                return wire, message

    return await asyncio.wait_for(read(), timeout=15)


async def test_device_lifetime_and_transfer(site, tmp_path):
    client = await account(site, "peerkeeper", tmp_path)
    with pytest.raises(rchat.ApiError):
        await rchat.Client(site, data_dir=tmp_path).create_identity(
            "Anonymous", interface=LOCAL
        )
    with pytest.raises(rchat.ApiError):
        await client.create_identity("Outside", interface=LOCAL, slot="../outside")
    me = await client.create_identity("Keeper", interface=LOCAL)
    assert isinstance(me, rchat.Identity)
    assert me.card.startswith("rcp1.")
    card = zlib.decompress(base64.urlsafe_b64decode(me.card[5:] + "==="), -15)
    assert json.loads(card)["sig_host"] == urlsplit(site).netloc
    with pytest.raises(rchat.ApiError):
        await client.open_identity(interface=LOCAL)
    with pytest.raises(rchat.ApiError):
        await me.add_contact(me.card)
    with pytest.raises(rchat.ApiError):
        await me.join("not an invite")
    with pytest.raises(rchat.ApiError):
        await me.export("short")
    secret = secrets.token_urlsafe(24)
    section = await me.export(secret)
    assert section["kdf"]["alg"] == "argon2id"
    assert secret not in json.dumps(section)
    await me.close()
    assert await me.next() is None
    same = await client.open_identity(interface=LOCAL)
    assert (same.id, same.device_id) == (me.id, me.device_id)
    await same.close()
    with pytest.raises(rchat.ApiError):
        await client.import_identity(
            section, "not the password", slot="moved", interface=LOCAL
        )
    moved = await client.import_identity(section, secret, slot="moved", interface=LOCAL)
    assert moved.id == me.id and moved.device_id != me.device_id
    await client.sign_out()
    assert await moved.next() is None


async def test_browser_pair_transfer(site, tmp_path):
    fixture = json.loads((ROOT / "assets/p2p/move.json").read_text(encoding="utf-8"))
    dump = base64.urlsafe_b64decode(fixture["deflated"] + "===")
    row = next(
        item[1]
        for item in map(json.loads, fixture["lines"])
        if isinstance(item, list) and item[0] == "self"
    )
    client = await account(site, "peertransfer", tmp_path)
    with pytest.raises(rchat.ApiError):
        await client.pair_identity(dump[:-8], interface=LOCAL)
    me = await client.pair_identity(dump, interface=LOCAL)
    assert me.id == row["cert"]["ik"]
    assert me.device_id != row["cert"]["dk"]
    records = [
        item for item in map(json.loads, fixture["lines"]) if isinstance(item, list)
    ]
    dm_id = next(
        r["id"] for table, r, *_ in records if table == "rooms" and r["kind"] == "dm"
    )
    expected = {
        r["id"]
        for table, r, *_ in records
        if table == "events"
        and r["room"] == dm_id
        and r["type"] == "msg"
        and not r["redacted"]
    }
    restored = await me.room(dm_id)
    assert {post.id for post in await restored.channels[0].history()} == expected
    await client.close()


async def test_reconnect_after_identity_move(site, tmp_path):
    owner = await account(site, "peertraveler", tmp_path)
    guest = await account(site, "peerstation", tmp_path)
    async with owner, guest:
        source = await owner.create_identity("Traveler", interface=LOCAL)
        other = await guest.create_identity("Station", interface=LOCAL)
        dm = await source.add_contact(other.card)
        mirror = await other.add_contact(source.card)
        await source.connect(dm.id)
        first = await dm.channels[0].send("before move")
        assert (await receive(other, "msg"))[1].id == first.id
        password = secrets.token_urlsafe(24)
        section = await source.export(password)
        await source.close()
        moved = await owner.import_identity(
            section, password, interface=LOCAL, slot="moved"
        )
        restored = await moved.room(dm.id)
        assert [m.id for m in await restored.channels[0].history()] == [first.id]
        await asyncio.wait_for(moved.connect(dm.id), timeout=15)
        second = await restored.channels[0].send("after move")
        assert (await receive(moved, "msg"))[1].id == second.id
        assert (await receive(other, "msg"))[1].id == second.id
        await other.close()
        reopened = await guest.open_identity(interface=LOCAL)
        room = await reopened.room(mirror.id)
        assert [m.id for m in await room.channels[0].history()] == [first.id, second.id]
        with pytest.raises(rchat.ApiError):
            await reopened.add_contact(source.card)
        await asyncio.wait_for(reopened.connect(room.id), timeout=15)
        reply = await room.channels[0].send("welcome back")
        assert (await receive(moved, "msg"))[1].id == reply.id


async def test_message_delivery_and_command_authority(site, tmp_path):
    owner = await account(site, "peerwriter", tmp_path)
    guest = await account(site, "peerreader", tmp_path)
    first = await owner.create_identity("Writer", interface=LOCAL)
    second = await guest.create_identity("Reader", interface=LOCAL)
    dm = await first.add_contact(second.card)
    mirror = await second.add_contact(first.card)
    assert dm.id == mirror.id and dm.kind == "p2p_dm"
    called = []
    done = asyncio.Event()
    observed = []

    @owner.command()
    async def echo(ctx, word):
        called.append((ctx.message.author.username, word))
        done.set()

    @owner.event
    async def on_message(message):
        observed.append(message.id)

    async with owner, guest:
        await first.connect(dm.id)
        people, cursor = await dm.members()
        assert {p.author.username for p in people} == {first.id, second.id}
        assert cursor is None
        ch = dm.channels[0]
        remote = await mirror.channels[0].send("!echo visitor")
        _, incoming = await receive(first, "msg")
        assert incoming.id == remote.id and incoming.author.username == second.id
        assert incoming.raw["ev"]["type"] == "msg"
        local = await incoming.reply("!echo owner")
        await asyncio.wait_for(done.wait(), timeout=10)
        assert called == [(first.id, "owner")]
        assert observed == [remote.id, local.id]
        await local.react("👍")
        reaction, message = await receive(second, "react")
        assert message is None and reaction["c"]["target"] == local.id
        assert reaction["c"]["on"]
        await local.unreact("👍")
        assert not (await receive(second, "react"))[0]["c"]["on"]
        with pytest.raises(rchat.ApiError):
            await incoming.edit("other user's edit")
        edited = await local.edit("edited text")
        assert edited.id == local.id and edited.content == "edited text"
        reply = await local.thread("in thread")
        assert [m.id for m in await local.replies()] == [reply.id]
        assert [m.id for m in await ch.history(before=edited.before)] == [remote.id]
        await reply.delete()
        assert await local.replies() == []
        sent = await ch.send_file("caption", "hello.txt", b"hello")
        assert sent.raw["c"]["att"][0]["size"] == 5

    restored = await owner.open_identity(interface=LOCAL)
    saved = await restored.room(dm.id)
    assert [m.content for m in await saved.channels[0].history()] == [
        "!echo visitor",
        "edited text",
        "caption",
    ]
    await owner.close()

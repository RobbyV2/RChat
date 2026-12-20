#!/usr/bin/env python3
"""Run the native peer side of scripts/p2p_firefox.ts on a disposable instance.

The harness provides the instance URL, a local interface, a contact code and
a private server invitation. It reads our public contact code on stdout.
"""

import asyncio
import secrets
import sys
import tempfile

import rchat


async def receive(me: rchat.Identity, room: str, text: str) -> rchat.Message:
    while event := await me.next():
        _, message = event
        if (
            message is not None
            and message.place.id == room
            and message.author.username != me.id
            and message.content == text
        ):
            return message
    raise RuntimeError("Peer disconnected before the message arrived")


async def exchange(origin: str, interface: str, data: str) -> None:
    code = await asyncio.to_thread(input)
    auth = await rchat.Client(origin).api.call(
        "register",
        body={
            "username": "native" + secrets.token_hex(4),
            "password": secrets.token_urlsafe(32),
            "avatar_kind": "identicon",
        },
    )
    async with rchat.Client(origin, token=auth["token"], data_dir=data) as client:
        me = await client.create_identity("Native", interface=interface)
        dm = await me.add_contact(code)
        print(me.card, flush=True)
        message = await receive(me, dm.id, "hello from browser")
        blob = bytes(((i // 1024 + i) & 255) for i in range(3 * 1024 * 1024))
        await message.channel.send_file("hello from native", "native.bin", blob)
        await receive(me, dm.id, "verified file")
        await message.react("👍")
        invitation = await asyncio.to_thread(input)
        room = await me.join(invitation)
        members, more = await room.members()
        assert more is None and {m.author.username for m in members} == {
            me.id,
            message.author.username,
        }
        general = next(c for c in room.channels if c.name == "general")
        await general.send("hello in the room from native")
        response = await receive(me, room.id, "hello in the room from browser")
        await response.react("👍")
        assert (await general.history())[-1].id == response.id


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        asyncio.run(
            asyncio.wait_for(exchange(sys.argv[1], sys.argv[2], directory), timeout=110)
        )

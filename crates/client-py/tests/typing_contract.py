from rchat import Client
from rchat._api import AccountView, Member, ServerDetail
from typing_extensions import assert_type


async def probe(client: Client) -> None:
    assert_type(await client.api.call("me"), AccountView)
    assert_type(
        await client.api.call("get_server", path={"name": "rchat"}), ServerDetail
    )
    assert_type(await client.api.call("me", raw=True), bytes)
    async for page in client.api.pages("list_members", path={"name": "rchat"}):
        assert_type(page, list[Member])


async def peers(client: Client, card: str) -> None:
    from rchat import Identity, Message, Place

    me = await client.open_identity(interface="127.0.0.1")
    assert_type(me, Identity)
    direct = await me.add_contact(card)
    assert_type(direct, Place)
    post = await direct.channels[0].send_file("hello", "file", b"value")
    assert_type(post, Message)
    assert_type(post.before, int)

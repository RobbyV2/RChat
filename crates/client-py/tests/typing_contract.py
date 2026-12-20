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

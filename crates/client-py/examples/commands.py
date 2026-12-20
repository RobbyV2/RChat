"""Post !echo hello in rchat from the same account to change that post to hello."""

import os

import rchat

client = rchat.Client(os.environ["RCHAT_URL"], token=os.environ["RCHAT_TOKEN"])
client.subscribe(os.environ.get("RCHAT_SERVER_NAME", "rchat"))


@client.event
async def on_ready() -> None:
    me = await client.api.call("me")
    print(f"Ready as {me['username']}", flush=True)


@client.command()
async def echo(ctx: rchat.Context, *words: str) -> None:
    if words:
        await ctx.edit(" ".join(words))


client.run()

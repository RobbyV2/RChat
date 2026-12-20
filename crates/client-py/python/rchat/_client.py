"""Keep handler coroutines on the asyncio loop that started the client."""

from __future__ import annotations

import asyncio
import inspect
import logging
import os
from collections.abc import Awaitable, Callable
from types import TracebackType
from typing import TYPE_CHECKING, Any, TypeVar, cast

from . import _native
from .api import Api

if TYPE_CHECKING:
    from typing_extensions import Self

    from ._api import Me

Handler = Callable[..., Awaitable[None]]
H = TypeVar("H", bound=Handler)
SecondFactor = Callable[[list[str]], Awaitable[tuple[str, bool] | None]]
_log = logging.getLogger("rchat")

# Match the hook names used by Rust's EventHandler for these wire events.
_HOOKS = {
    "message_updated": "message_edit",
    "message_deleted": "message_delete",
    "reaction_added": "reaction_add",
    "reaction_removed": "reaction_remove",
    "member_joined": "member_join",
    "member_left": "member_leave",
    "error": "gateway_error",
}


async def _decline(methods: list[str]) -> None:
    return None


class Client:
    """Use a personal token or call sign_in before starting the gateway."""

    def __init__(
        self,
        origin: str,
        *,
        token: str | None = None,
        data_dir: str | os.PathLike[str] | None = None,
        proxy: str | None = None,
        prefix: str = "!",
    ):
        self._client = _native.Client(
            origin, token, os.fspath(data_dir) if data_dir is not None else None, proxy
        )
        self.api = Api(self)
        self.identity: _native.Identity | None = None
        self.prefix = prefix
        self._handlers: dict[str, Handler] = {}
        self._commands: dict[str, Handler] = {}
        self._servers: set[str] = set()
        self._watches: dict[int, tuple[str, int, int]] = {}
        self._task: asyncio.Task[None] | None = None
        self._opening = False
        self._closing = False

    @property
    def origin(self) -> str:
        return self._client.origin

    async def sign_in(
        self, username: str, password: str, *, second_factor: SecondFactor = _decline
    ) -> Me:
        """The optional callback returns (code, is_recovery_code) or None."""
        self._client, account = await self._client.sign_in(
            username, password, second_factor
        )
        return cast("Me", account)

    async def save_session(self) -> None:
        await self._client.save_session()

    async def restore_session(self) -> bool:
        restored = await self._client.restore_session()
        if restored is None:
            return False
        self._client = restored
        return True

    async def sign_out(self) -> None:
        await self.close()
        await self._client.sign_out()

    async def server(self, name: str) -> _native.Place:
        return await self._client.server(name)

    async def dm(self, username: str) -> _native.Place:
        return await self._client.dm(username)

    async def _attach(self, identity: _native.Identity) -> _native.Identity:
        if self.identity is not None:
            await self.identity.close()
        self.identity = identity
        return identity

    async def create_identity(
        self,
        name: str,
        *,
        interface: str,
        slot: str = "default",
        allowed_relays: tuple[str, ...] = (),
    ) -> _native.Identity:
        """Register a new peer device on a selected local interface."""
        return await self._attach(
            await self._client.create_identity(
                slot, interface, list(allowed_relays), name
            )
        )

    async def open_identity(
        self,
        *,
        interface: str,
        slot: str = "default",
        allowed_relays: tuple[str, ...] = (),
    ) -> _native.Identity:
        """Open a previously created device belonging to this account."""
        return await self._attach(
            await self._client.open_identity(slot, interface, list(allowed_relays))
        )

    async def import_identity(
        self,
        section: object,
        passphrase: str,
        *,
        interface: str,
        slot: str = "default",
        allowed_relays: tuple[str, ...] = (),
    ) -> _native.Identity:
        """Move an exported identity to a fresh device in a new slot."""
        return await self._attach(
            await self._client.import_identity(
                slot, interface, list(allowed_relays), section, passphrase
            )
        )

    async def pair_identity(
        self,
        dump: bytes,
        *,
        interface: str,
        slot: str = "default",
        allowed_relays: tuple[str, ...] = (),
    ) -> _native.Identity:
        """Consume a private transfer dump from a verified pairing channel."""
        return await self._attach(
            await self._client.pair_identity(
                slot, interface, list(allowed_relays), dump
            )
        )

    def subscribe(self, server: str) -> None:
        """Select a server before starting the event loop."""
        if self._opening or self._task is not None:
            raise RuntimeError("Choose subscriptions before starting the gateway")
        self._servers.add(server)

    def watch(self, server: str, channel: int | str, *, after: int | str = 0) -> None:
        """Also recover messages after this id on reconnect."""
        self.subscribe(server)
        self._watches[int(channel)] = (server, int(channel), int(after))

    def event(self, handler: H) -> H:
        """Register an on_* coroutine by name."""
        if not inspect.iscoroutinefunction(handler) or not handler.__name__.startswith(
            "on_"
        ):
            raise TypeError("Expected an async on_* handler")
        self._handlers[handler.__name__] = handler
        return cast(H, handler)

    def command(self, name: str | None = None) -> Callable[[H], H]:
        """Run for live commands authored by the signed-in account only."""

        def register(handler: H) -> H:
            if not inspect.iscoroutinefunction(handler):
                raise TypeError("Expected an async command")
            self._commands[name or handler.__name__] = handler
            return cast(H, handler)

        return register

    async def _error(self, exc: Exception) -> None:
        # Exceptions may contain messages or credentials. Only log class names.
        _log.error("RChat handler raised %s", type(exc).__name__)
        if handler := self._handlers.get("on_error"):
            try:
                await handler(exc)
            except Exception as nested:  # noqa: BLE001 - isolate the error hook too
                _log.error("on_error raised %s", type(nested).__name__)

    async def _invoke(self, handler: Handler | None, *args: Any) -> None:
        if handler and not self._closing:
            try:
                await handler(*args)
            except Exception as exc:  # noqa: BLE001 - keep dispatching after user code fails
                await self._error(exc)

    async def _listen(self, events: _native.Events) -> None:
        while not self._closing:
            try:
                event = await events.next()
            except _native.ApiError as exc:
                await self._error(exc)
                continue
            if event is None:
                break
            kind, data, message, context = event
            if kind == "peer":
                await self._invoke(self._handlers.get("on_peer_raw"), data)
                if message is None:
                    continue
                kind = "message"
            elif kind in ("message", "raw"):
                wire_type = data["type"]
                await self._invoke(self._handlers.get("on_raw"), data)
                kind = _HOOKS.get(wire_type, wire_type)
            args = (
                () if kind == "ready" else (message if message is not None else data,)
            )
            await self._invoke(self._handlers.get("on_" + kind), *args)
            if context is not None:
                await self._invoke(
                    self._commands.get(context.name), context, *context.args
                )

    async def _open(self) -> asyncio.Task[None]:
        if self._opening or self._task is not None:
            raise RuntimeError("The gateway is already running")
        self._opening = True
        self._closing = False
        try:
            events = await self._client.events(
                self.prefix,
                sorted(self._servers),
                list(self._watches.values()),
                self.identity,
            )
        finally:
            self._opening = False
        self._task = asyncio.create_task(self._listen(events), name="rchat")
        return self._task

    async def start(self) -> None:
        """Listen until close is called or the session ends."""
        task = await self._open()
        try:
            await task
        except asyncio.CancelledError:
            if not self._closing:
                raise
        finally:
            if self._task is task:
                self._task = None

    def run(self) -> None:
        """Start an asyncio loop for a standalone script."""
        asyncio.run(self.start())

    async def close(self) -> None:
        """Stop listening while keeping the signed-in session."""
        self._closing = True
        if self.identity is not None:
            await self.identity.close()
            self.identity = None
        task = self._task
        if task is not None and task is not asyncio.current_task():
            task.cancel()
            try:
                await task
            except asyncio.CancelledError:
                pass
            finally:
                self._task = None

    async def __aenter__(self) -> Self:
        if self._handlers or self._commands:
            await self._open()
        return self

    async def __aexit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        tb: TracebackType | None,
    ) -> None:
        await self.close()

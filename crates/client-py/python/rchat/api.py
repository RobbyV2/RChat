"""Call operations by their IDs in the server's OpenAPI document."""

from __future__ import annotations

import json
from collections.abc import AsyncIterator, Mapping, Sequence
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from ._api import OperationId
    from ._client import Client

Path = Mapping[str, str | int]
File = tuple[str, str, bytes]


def _parts(path: Path | None) -> dict[str, str]:
    return {key: str(value) for key, value in (path or {}).items()}


class Api:
    def __init__(self, owner: Client):
        self._owner = owner

    async def call(
        self,
        operation: OperationId,
        *,
        path: Path | None = None,
        query: Mapping[str, Any] | None = None,
        headers: Mapping[str, str] | None = None,
        body: Any = None,
        form: Sequence[tuple[str, str]] | None = None,
        files: Sequence[File] | None = None,
        png: bool = False,
        raw: bool = False,
    ) -> Any:
        """Send JSON or bytes. Use (field, filename, bytes) triples for uploads."""
        if png and not isinstance(body, bytes):
            raise ValueError("Use a bytes body for a PNG")
        if form is not None or files is not None:
            if body is not None:
                raise ValueError("Form data and a request body are mutually exclusive")
            kind = "multipart" if files is not None else "form"
        elif isinstance(body, bytes):
            kind = "png" if png else "bytes"
        else:
            kind = "empty" if body is None else "json"
        data, _ = await self._owner._client.call(
            operation,
            _parts(path),
            dict(query or {}),
            dict(headers or {}),
            body,
            kind,
            list(form or ()),
            list(files or ()),
        )
        if raw:
            return data
        return json.loads(data) if data else None

    async def pages(
        self,
        operation: OperationId,
        *,
        path: Path | None = None,
        query: Mapping[str, Any] | None = None,
        headers: Mapping[str, str] | None = None,
    ) -> AsyncIterator[Any]:
        """Fetch cursor pages on demand, stopping when the response omits its cursor."""
        client = self._owner._client
        if not client.paged(operation):
            raise ValueError("Expected an operation with cursor pagination")
        params = dict(query or {})
        seen = {str(params["cursor"])} if "cursor" in params else set()
        while True:
            data, cursor = await client.call(
                operation,
                _parts(path),
                params,
                dict(headers or {}),
                None,
                "empty",
                [],
                [],
            )
            if cursor is not None and (not cursor or cursor in seen):
                raise ValueError("The server returned an invalid pagination cursor")
            yield json.loads(data) if data else None
            if cursor is None:
                break
            seen.add(cursor)
            params["cursor"] = cursor

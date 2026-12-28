---
title: REST API
description: Conventions of the REST API and where the reference comes from.
sidebar:
  order: 2
---

The [REST API reference](/docs/reference/api/) lists every endpoint with parameters, bodies, answers and errors, generated from the server's OpenAPI document. A running instance serves the OpenAPI document at `/api/v1/openapi.json` and Swagger UI at `/api/v1/swagger-ui` unless `SWAGGER_UI` is `off`. Both answer only requests with a session token. Site administration endpoints are left out of the document.

## Conventions

- Paths start with `/api/v1`. `/api/...` without a version is the latest version.
- JSON is the default for structured bodies. Clients can also negotiate Protobuf. Timestamps are Unix seconds unless a field says otherwise.
- Server names and usernames match case-insensitively by their lowercase form. Answers carry the lowercase `name` or `username` and a `display_name`.
- List endpoints answer with a JSON array. When more items follow, the `X-Next-Cursor` header holds an opaque cursor for the `cursor` query parameter of the next page. The header is absent on the last page. Each endpoint lists a page size.

## Protobuf bodies

Use the same HTTP method, URL, credentials, trust tokens, and OpenAPI fields. To request a binary answer, include this header on an ordinary API call.

```http
Accept: application/vnd.rchat.v1+protobuf, application/json;q=0.9
```

Read the response's `Content-Type` on each call, including errors. The web client, Rust and Python libraries, and CLI send JSON until the instance returns a Protobuf answer. They then send supported bodies with `Content-Type: application/vnd.rchat.v1+protobuf`. A JSON request can receive a binary answer and vice versa. A 415 switches subsequent requests back to JSON. Clients never repeat a write to negotiate a format. Status codes, pagination, retry headers and permission checks are unchanged.

The [client libraries](/docs/api/client-library/) handle negotiation automatically. Rust's `client.api().call` and Python's `raw=True` still return JSON bytes for structured responses and the original bytes for file downloads.

The body is one `rchat.api.v1.Document` from `proto/rchat/api/v1/api.proto`. Its field names and values follow the operation's existing schema. For example, `{"ok":true}` has one name, `ok`, and two nodes. The root declares an object of size one and the next node has name index 1 and Boolean value true.

- Encode fields in ascending tag order with the generated Protobuf encoders. Use one unique table entry per field name, in first-use order. Names and string values contain strict UTF-8, preserving a leading U+FEFF.
- Write the root and its descendants in preorder. Objects and arrays count immediate children. Each object member has a one-based name index. The root and array elements have index zero. Omit absent fields and encode explicit null with `null_value = true`.
- Use unsigned integers for nonnegative whole numbers, signed integers for negative ones, and doubles for finite fractional numbers. Integer fields keep all 64 bits. A repeated object key or singular wire field, an unknown tag, an invalid reference or an incomplete tree is rejected.
- A document allows up to 65,536 nodes, 8,192 names and 48 levels below its root. Both the wire body and its expanded JSON representation must fit in 4 MiB. Each route's existing limits also apply. A large or unrepresentable answer can still arrive as JSON.

Multipart uploads, raw files, forms, streams, signed bodies, compressed and ETag-protected responses, incoming webhooks and external protocols retain their own formats. An upload can still receive a binary API result. Discovery through `/.well-known/rchat` stays JSON.

## Application permissions

Each OpenAPI operation has an `x-rchat-scope` field. It lists the possible uses of the operation. For each use, `permissions` lists every permission the application needs and `data` describes what those permissions cover. A value of `"never"` means an application token cannot authorize that use. Public endpoints remain available without a token.

For example, `DELETE /api/v1/messages/{id}` requires `messages.send` to delete your own channel message and `moderation` to delete someone else's. In a DM, `dms.send` covers your own messages. Deleting someone else's DM is marked `"never"`. The server determines which rule applies from the message and its author. The account still needs permission to perform the action.

## Servers you can't open

Without access, a password-protected server is indistinguishable from one that does not exist. Every endpoint that takes a server name answers both with `404 {"error": "Server not found or wrong password"}`. Endpoints that take a channel or message id answer `404 {"error": "Not found"}` for ids that do not exist, that you cannot see, or that belong to a server you cannot open. A ban answers 403 only after access was proven. `GET /api/v1/servers/{name}/available` is the one endpoint that tells whether a name is taken.

While the instance's `server_joining` is `invites` or `nobody`, non-members also get 404 for passwordless servers.

## Events

Most writes also emit realtime events to the connections that may see the change. Each operation in the reference names the events it emits, and [Realtime events](/docs/api/realtime/) lists them all.

## The instance

| Path                     | Answers                                              |
| ------------------------ | ---------------------------------------------------- |
| `GET /api/v1/instance`   | The instance's name, id, addresses and limits.       |
| `GET /api/v1/settings`   | The site switches, without a token.                  |
| `GET /.well-known/rchat` | Discovery for other instances and apps.              |
| `GET /api/v1/health`     | 200 while the process runs.                          |
| `GET /api/v1/ready`      | 200 while the instance takes traffic, 503 otherwise. |

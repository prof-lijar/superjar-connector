# Protocol v1

API prefix `/api/v1`. Endpoints consume and return JSON unless specified. API errors include a code, message and request ID. The public health endpoint is `GET /healthz`.

| Method | Path | Purpose |
|---|---|---|
| POST | /login | Exchange enrolled access key (`{"key":"…"}`) for session cookie |
| GET | /me | Identity, CSRF token, device and profile |
| GET | /sessions | Visible session metadata |
| POST | /sessions | Authorized principal creates a session in its configured profile, with Idempotency-Key and label/profile_id |
| GET | /sessions/{id} | Session metadata |
| POST | /sessions/{id}/attach | Owner of session requests short-lived proof |
| POST | /sessions/{id}/takeover | Authorized actor transfers writer control, with confirm=true |
| POST | /sessions/{id}/terminate | Authorized actor terminates, with confirm=true |
| POST | /sessions/{id}/delete | Authorized actor removes a completed session from the list, with confirm=true |
| GET | /sessions/{id}/terminal | WebSocket upgrade |
| GET | /status | Owner device status |
| GET | /admin/principals | Owner identity listing |
| POST | /admin/principals/{id}/revoke | Owner revokes another principal, with confirm=true |
| POST | /logout | Invalidate current access session |

POST requests require an exact Origin and, after login, `X-CSRF-Token` from `/me`. Create accepts a label and the authorized profile ID returned by `/me`: `dot-default` for Dot, or `owner-default` for the specifically bound Owner when enabled. A repeated identical creation key returns the original session. A different payload with the same principal/key returns 409. Deleting a completed session hides its metadata in the UI and API while retaining audit and idempotency records. A replay of a deleted session’s creation key returns 404. Attempting to delete a live session returns 409.

Use WS subprotocol `superjar-terminal.v1`. Send an initial text frame `{"type":"attach","nonce":"…","cols":120,"rows":36}` within five seconds. The proof expires after 30 seconds and is single use. Wait for the status `ready` before sending input. Binary frames contain opaque PTY bytes. Text `{"type":"resize","cols":100,"rows":30}` resizes the PTY. Status frames communicate controller loss, auth errors and other state. Policy failures use standard close code 1008. Individual frames are capped at 64 KiB and control JSON at 8 KiB. Sizes must be 1–500 rows and columns. A lost socket never replays input.

The local broker uses length-prefixed frames over a Unix socket: four-byte network-order payload length, then one-byte kind (1 raw data, 2 JSON) and payload. Worker requests are list, create, terminate, and attach, with UUID and size where applicable. Attach changes that connection into a bidirectional stream; broker socket closure reaps the PTY attach process while tmux continues.

# ArcCode relay

Lets the ArcCode app on an iPhone reach its Mac when the two are not on the same network. A Cloudflare Worker with one Durable Object for each Mac.

- It copies bytes. What goes through is the TLS 1.3 connection of the phone to the Mac, and the phone only accepts the certificate whose fingerprint it scanned. The relay can neither read it nor take the place of the Mac.
- A Mac keeps one connection to it, only while a phone is linked or a code is shown, and unless "Away from this network" is off in Settings › iPhone.
- The name of a room is the digest of a secret only the Mac has. The phone gets the name from the QR code.
- It logs nothing, and keeps only how many notifications each Mac asked for in the hour. A notification says that an agent asks or has finished, never a title, a command or a reply.

| Path | Who | What |
| --- | --- | --- |
| `/mac` | the Mac, with its secret | The connection it keeps. It hears `{"open": link}` when a phone comes. |
| `/mac/<link>` | the Mac, with its secret | The other end for that phone |
| `POST /push` | the Mac, with its secret | Sends alerts (120 per hour) or Live Activity updates (900 per hour). Each update carries a phase and an encrypted status line. |
| `/phone/<room>` | the phone | Hears `ready` once the Mac is there, then the bytes go both ways |

The Mac side is `packages/core/native/agent/host/src/relay.rs`, the phone side `Bridge` in `packages/mobile/lib/mac.dart`. Another relay can be written as `relay` in the `phones.json` of the Mac.

It needs three secrets to notify phones: `APNS_KEY` (the `.p8` key), `APNS_KEY_ID` and `APNS_TEAM_ID`.

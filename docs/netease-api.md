# Netodia direct NetEase API

Protocol reference: [api-enhanced](https://github.com/NeteaseCloudMusicApiEnhanced/api-enhanced/tree/2db6684453297ee86dec0492842f2320b08182d9), commit `2db6684453297ee86dec0492842f2320b08182d9`.
The endpoint registry is `netodia-net::netease::endpoints`. YesPlayMusic's wrapper routes are not wire URLs.

| Capability | Wire path | Protocol | Result |
| --- | --- | --- | --- |
| QR login | `/api/login/qrcode/{unikey,client/login}` | EAPI | key, QR state; direct desktop EAPI context, without anonymous-device registration |
| Phone / email | `/api/w/login{,/cellphone}` | WEAPI / EAPI | session, Account |
| Account | `/api/nuser/account/get` | WEAPI | Account |
| Discovery / charts | `/api/personalized/playlist`, `/api/toplist` | WEAPI / EAPI | Playlist list |
| Search | `/api/cloudsearch/pc` | EAPI | SearchResult |
| Playlist | `/api/v6/playlist/detail` | EAPI | Playlist, ordered songs |
| Song detail | `/api/v3/song/detail` | WEAPI | songs, privileges |
| Album / artist | `/api/v1/{album,artist}/{id}` | WEAPI | detail, songs |
| Playback | `/api/song/enhance/player/url/v1` | XEAPI | transient StreamTicket |
| Lyrics | `/api/song/lyric` | EAPI | original, translation, romanization |
| Daily / FM | `/api/v3/discovery/recommend/songs`, `/api/v1/radio/get` | WEAPI | songs |
| Favorites | `/api/song/like/get`, `/api/radio/like` | WEAPI | IDs, acknowledgement |
| Listening history | `https://clientlog3.music.163.com/api/clientlog/encrypt/upload?multiupload=true` | NCBL v3 multipart | separate `_plv` and `_pld` file receipts |
| Saved content | `/api/{user/playlist,album/sublist,artist/sublist}` | WEAPI | entity lists |

XEAPI bootstraps its public key from `/api/bsr/sk/get`, verifies the response HMAC,
then wraps a random AES key with ephemeral X25519 and AES-GCM. Guest sessions
use `/api/register/anonimous`. Credentials are attached only to NetEase API calls,
never to a returned CDN address. Safe reads receive at most two attempts. The client
never repeats a potentially delivered write. Session generations reject stale responses.

### Listening time

The old feedback endpoint can acknowledge an event without crediting listening time.
The [desktop reporting comparison](https://github.com/MeiloX/MeiloX-Netease-Source/pull/4)
documents this behavior. The upload format follows API Enhanced's
[scrobble_v1](https://cdn.jsdelivr.net/npm/@neteasecloudmusicapienhanced/api@4.42.0/module/scrobble_v1.js)
and [NCBL format](https://cdn.jsdelivr.net/npm/@neteasecloudmusicapienhanced/api@4.42.0/util/ncbl.js).
Each file carries one small Zstandard frame and the signed-in desktop session. Its HTTP
cookie and file metadata use the same device ID and account. No log files are saved to disk.

`netodia-app::tasks::netease_listening` samples the player every 500 ms. Only signed-in
cloud songs with advancing playback count. After one second of actual listening, it queues
one `_plv` start event. A track change, stop or clean exit queues a separate `_pld`
duration event even if the start request failed. Both timestamps are captured before queuing.
Repeating a track starts a new listen. Pausing, seeking or changing quality keeps the current one.

The duration event carries elapsed listening seconds in `time` and `realtime`, capped at the
known song length. It excludes paused or stalled time, seek jumps and system suspension.
The last known position within two sampling intervals of the end, adjusted for speed,
indicates `playend`. Other finishes use `interrupt`. Mixed queues use the track as the source.

The worker drops events from previous accounts. A connection failure before transmission
can use the [alternate NetEase host](https://github.com/Wow-CaiCai/Coda/blob/1e8deb626ff2b2d270bd967a2a9e1c8f674b8c4c/docs/archive/netease-playback-history-diagnosis.md)
at `music.163.com` with the same upload path. The worker never repeats a possibly delivered
write. It clears the recent-song cache only after HTTP success, business code 200 and an
exact match for the filename in `data.successfiles`. Errors produce sanitized log warnings.

Sampling can miss sub-second boundaries. The in-memory queue holds 64 events and has two
seconds to drain at exit. Crashes, offline exits or queue overflow can lose pending events.
For an account-level check, compare today's listening time in the official client before
and after playing several full cloud songs in Netodia. Allow for processing delays.
The receipt confirms file acceptance. NetEase decides which statistics include the listen.

### Account sessions

QR login follows the YesPlayMusic/API Enhanced request defaults. It requests a QR key
directly over EAPI with the desktop cookie profile and iPhone user agent. It must not
register an anonymous XEAPI session before creating the QR key; that changes the device
context and can trigger the phone's environment-risk rejection.

`netodia-app::cloud::CloudService` owns login and account transitions. Successful
sessions store only the NetEase cookie and device identifier in the OS credential
store; passwords are never persisted. When the system store is unavailable, login
works for the current process and the UI receives a notice. Startup restoration
retries transient network failures and removes credentials only after the server
rejects the session. Account transitions cancel the prior account task token.

Run unit tests with `cargo test --locked -p netodia-net --lib`.
Run session state checks with `cargo test --locked -p netodia-app --lib cloud::tests`.
Run the public protocol probe with `cargo run --locked -p netodia-net --example netease_probe`.
The probe prints counts and permission status, never cookies or signed URLs.
Password/QR account validation remains a manual release check with a user's own account.

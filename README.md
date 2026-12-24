# Upcast

Publish videos to your own YouTube channel and TikTok account from the command line.
Upcast uploads a video file with its title, description, tags, thumbnail and publishing schedule, then can check processing status, change privacy and post a first comment — so a video can go from a render folder to YouTube without opening a browser.

- Homepage: <https://upcast.enviest.com>
- Privacy policy: <https://upcast.enviest.com/privacy/> · Terms: <https://upcast.enviest.com/terms/>

> CLI messages (progress, warnings, errors, the browser sign-in page and the TikTok confirmation) are in English by default; set `UPCAST_LANG=ko` to get all of them in Korean. `--help` text is always English. Results are printed as JSON on stdout, and the JSON keys do not depend on the language.

## Install

**macOS / Linux (shell)**

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/YeongCheon/upcast/releases/latest/download/upcast-installer.sh | sh
```

**Windows (PowerShell)**

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/YeongCheon/upcast/releases/latest/download/upcast-installer.ps1 | iex"
```

**npm**

```sh
npm install -g upcast-cli   # installs the `upcast` command
npx upcast-cli --help       # or run without installing
```

Prebuilt binaries for every platform are also on the [Releases](https://github.com/YeongCheon/upcast/releases) page.

### Build from source

```sh
cargo install --git https://github.com/YeongCheon/upcast
```

Release builds include Upcast's OAuth client. A build from source does not, so put your own OAuth **Desktop app** client (downloaded from Google Cloud console, YouTube Data API v3 enabled) at `~/.config/upcast/client.json`, or set `UPCAST_CLIENT_ID` and `UPCAST_CLIENT_SECRET` while building.

## Usage

```sh
upcast auth   --profile mychannel   # once: pick the Google account and channel in the browser
upcast whoami --profile mychannel
upcast profiles                     # every saved profile and the account behind it (no network)

upcast upload video.mp4 --profile mychannel \
  --title "Title" --description-file desc.txt --tags "tag1,tag2" \
  --category 22 --language en \
  --thumbnail thumb.png \
  --privacy private --publish-at 2026-12-07T21:00:00+09:00 \
  --expect-channel UCxxxxxxxxxxxxxxxxxxxxxx

upcast auth   --profile mychannel --platform tiktok   # once: sign in to TikTok in the browser
upcast auth   --profile mychannel --analytics         # once, optional: also allow reading YouTube Analytics

# one command, several platforms (--to defaults to every platform you are signed in to)
upcast publish video.mp4 --profile mychannel --to youtube,tiktok \
  --title "Title" --caption-file caption.txt --tags "tag1,tag2" \
  --privacy private --privacy-tiktok private

upcast status VIDEO_ID --profile mychannel
upcast set-privacy VIDEO_ID public --profile mychannel
upcast comment VIDEO_ID "First comment" --profile mychannel

upcast videos    --profile mychannel --limit 20   # the channel's videos, newest first, with views and likes
upcast analytics VIDEO_ID --profile mychannel     # views, watch time, where viewers drop off (needs --analytics)
```

- One profile per channel. Tokens are stored in `~/.config/upcast/tokens/<platform>/<profile>.json` (folder 700, file 600; a legacy `tokens/<profile>.json` from earlier versions is still read and migrated); `UPCAST_CONFIG_DIR` moves the folder.
- `upcast auth` opens your default browser. With `UPCAST_NO_BROWSER=1` it only prints the sign-in URL (on stderr).
- `--synthetic` marks the video as altered or synthetic content (`containsSyntheticMedia`).
- `--publish-at` uploads as private and lets YouTube publish at that time (requires `--privacy private`).
- `--comment` is posted only for unlisted/public uploads; YouTube does not accept comments on private videos, so use `upcast comment` after changing privacy.
- `--thumbnail` needs custom-thumbnail permission on the channel (a verified channel). The thumbnail is set after processing finishes (`--thumbnail-wait`, default 600 s); a failure is reported but does not fail the upload.
- `--expect-channel` refuses to upload if the signed-in channel differs (exit code 5).
- Several channels: one profile per channel (`upcast auth --profile <name>`). `upcast profiles` shows which channel each profile is signed in to; for tokens saved before v0.2.2 the channel shows as `null` until you run `upcast whoami --profile <name>` once.
- `--dry-run` prints the request body only.
- If `ffprobe` is installed, Upcast warns when a video will not be treated as a Short.

### Publishing to YouTube and TikTok

`upcast publish` uploads one video to every platform in `--to`, YouTube first, then TikTok.

- `--privacy` is required when YouTube is a target (`--privacy-youtube` / `--privacy-tiktok` override it per platform; TikTok has no `unlisted`, so pass `--privacy-tiktok` when you use it). For `--to tiktok` it is optional. `--caption` / `--caption-file` is the YouTube description and the TikTok caption.
- **Preflight first.** Every target is checked before anything is uploaded: input, sign-in, `--expect-channel` / `--expect-tiktok`, TikTok's allowed privacy levels and maximum duration. If any check fails, nothing is uploaded.
- **TikTok needs a terminal confirmation for every post** (TikTok's Content Posting rules). Upcast shows the account, the video and the full caption, lets you edit the caption (for TikTok only; the YouTube description stays as given), offers to open the video in your default player as a preview, makes you pick the privacy level from the options TikTok allows for your account (there is no default; a value from `--privacy` / `--privacy-tiktok` is only shown as a hint), asks about comments, duets, stitches and commercial-content disclosure (none / your own brand / branded content / both, and shows the resulting TikTok label), shows TikTok's consent statement (Music Usage Confirmation, plus the Branded Content Policy for branded content) with links and a note that processing can take a few minutes, and posts only after you answer `y`. The confirmation is in English; `UPCAST_LANG=ko` switches it (like every other message) to Korean. Answering `n` (or closing stdin) skips TikTok and still publishes the other targets. Without a terminal, `publish` refuses TikTok; for unattended runs use `--to youtube`. Note that `publish` without `--to` includes TikTok as soon as you have logged in to TikTok, so cron jobs and other unattended scripts should always pass `--to youtube`.
- **TikTok posts are private until the app passes TikTok's audit.** Until then TikTok only allows `--privacy-tiktok private` (`SELF_ONLY`).
- Upload failures on one platform do not stop the others. The JSON on stdout has one entry per platform under `results`, each with `ok` and either the details, an `error` and `exit_code`, or `"skipped": "declined"`.
- `--synthetic` also sets TikTok's AI-generated content label. `--cover-time` picks the TikTok cover frame (seconds).
- `--dry-run` prints each target's request without signing in or asking anything.

### Analytics

`upcast videos` lists the signed-in channel's videos (newest first, `--limit` 1-500, default 50) with title, publish date, privacy, duration, views, likes and comments. It needs no extra permission.

`upcast analytics VIDEO_ID` reports a video's views, engaged views, watch time, likes, comments, shares, subscribers gained and its audience retention curve, plus the places where viewers drop off. It reads YouTube Analytics, which needs one extra, optional permission:

```sh
upcast auth --profile mychannel --analytics
```

- The permission is optional and per profile. Running `upcast auth` again **without** `--analytics` drops it locally only: the grant stays at Google until you revoke it in your Google Account permissions (https://myaccount.google.com/permissions). If you untick the box on Google's consent screen, sign-in still succeeds with a warning and `"analytics": false`; `whoami` and `profiles` show `"analytics": true|false`.
- The default range is the video's publish date through today (Pacific time); change it with `--start` / `--end` (`YYYY-MM-DD`). Use `--expect-channel` to refuse a profile that is signed in to a different channel (exit code 5).
- Data lags by 1-2 days, and a video with few views may come back with an empty retention curve (`retention` is `[]`). That means "no data yet", not zero; `retention_note` says why.
- `retention` has one point per step of the video: `ratio` (position, 0-1), `second`, `watch_ratio` (share of viewers still watching, which can exceed 1 when viewers replay a section) and `relative` (how well the video retains viewers compared with all YouTube videos of similar length, from 0 to 1 where 0.5 is the median; may be null).
- `drop_points` is derived from that curve: a point (0 s, 1.0) is assumed before the first sample, consecutive falling segments are merged, and the three largest losses are returned, largest first, as `from_second`, `to_second` and `lost`. `start_retention` is `watch_ratio` at the first point at or after 3 seconds.
- `engaged_ratio` is `engaged_views / views`: the share of views that did not swipe away early.
- Until Google has verified Upcast's use of this permission, the consent screen shows an "unverified app" warning that you have to click through.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | Success |
| 2 | Invalid input |
| 3 | Sign-in required (`upcast auth`) |
| 4 | API error |
| 5 | Channel or TikTok account mismatch |
| 6 | Partial success (`publish`): some platforms were published, some failed. Check `results` |

For `analytics`, exit code 3 also means the profile lacks analytics access (run `upcast auth --profile <name> --analytics`). Exit code 4 covers other API errors, such as the YouTube Analytics API being disabled in the Google Cloud project of a self-built OAuth client, or a video that is not on the signed-in channel.

For `publish`, when every platform fails the exit code is the first failure's code (3, 4, ...). A TikTok you decline at the confirmation is not a failure.

## Use with AI agents

This repository ships an agent skill ([`skills/upcast/SKILL.md`](skills/upcast/SKILL.md)) that teaches coding agents how to use Upcast safely: check the channel with `--expect-channel`, upload as private unless told otherwise, leave sign-in to you, read the exit codes, and (with analytics access) list your videos and show where viewers drop off.

Claude Code:

```
/plugin marketplace add YeongCheon/upcast
/plugin install upcast@upcast
```

Codex, Cursor, Gemini CLI and other agents that read `SKILL.md`:

```sh
npx skills add YeongCheon/upcast
```

A shorter summary for agents is also at [upcast.enviest.com/llms.txt](https://upcast.enviest.com/llms.txt).

## Privacy

Upcast runs entirely on your computer. Tokens stay in your home folder and API calls go directly from your computer to the YouTube Data API and, only if you use analytics, the YouTube Analytics API; no Google user data is sent to Enviest. Upcast requests `youtube.upload` (upload, thumbnails) and `youtube.force-ssl` (confirm channel, read status, change privacy, comment). If you opt in with `upcast auth --analytics`, it also requests `yt-analytics.readonly`, which lets Upcast read views, watch time and audience retention of your own videos. It is read-only, and the data stays on your computer. You can revoke access at any time in your [Google Account permissions](https://myaccount.google.com/permissions). Upcast's use of information received from Google APIs adheres to the [Google API Services User Data Policy](https://developers.google.com/terms/api-services-user-data-policy), including the Limited Use requirements. By using Upcast you agree to the [YouTube Terms of Service](https://www.youtube.com/t/terms).

## Development

```sh
cargo test
cargo clippy --all-targets
```

| File | Role |
|---|---|
| `src/main.rs` | CLI parsing (clap), commands, JSON output |
| `src/body.rs` | Request body, tag and schedule validation (pure functions) |
| `src/oauth.rs` | Loopback + PKCE sign-in, token storage and refresh |
| `src/youtube.rs` | YouTube API calls, resumable upload (8 MiB chunks, retries on 5xx/network errors) |
| `src/tiktok.rs` | TikTok Content Posting API: creator info, chunked upload, status polling |
| `src/confirm.rs` | Interactive TikTok pre-post confirmation |
| `src/lang.rs` | Language of all user-facing messages: TikTok prompts, progress, warnings, errors (English, or Korean with `UPCAST_LANG=ko`; `--help` stays English) |
| `src/relay.rs` | TikTok sign-in through the OAuth relay, token refresh |
| `src/publish.rs` | `publish` flow: preflight all targets, publish in order, aggregate results and exit code |
| `src/targets.rs` | YouTube and TikTok targets for `publish`, shared YouTube upload |
| `src/analytics.rs` | `videos` and `analytics`: YouTube Analytics reports, retention curve and drop-point rules |
| `src/profiles.rs` | `profiles`: list saved tokens per profile and platform |
| `src/config.rs` | Config folder, OAuth client (`client.json` or built-in), private file writes |
| `src/probe.rs` | Read size and duration with ffprobe |

Releases are built by [dist](https://github.com/axodotdev/cargo-dist): pushing a tag like `v0.1.0` builds all platforms, creates the GitHub release and publishes the npm package.

## License

MIT

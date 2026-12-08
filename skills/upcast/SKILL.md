---
name: upcast
description: Use when the user asks to upload, publish, schedule or post a finished video to their own YouTube channel or TikTok account, to change a YouTube video's privacy, to check whether an upload finished processing, or to comment on their own video — from a script or the terminal with the `upcast` CLI.
---

# Upcast

`upcast` is a command-line tool that uploads videos to the user's own YouTube channel and can post them to the user's TikTok account. It runs on the user's computer, under the accounts the user signed in with.

Every command prints **one JSON object on stdout**. Progress and errors go to **stderr**. The **exit code** says what happened. On failure nothing is printed on stdout.

## Before the first upload

1. Check it is installed: `upcast --version`. If it is missing, install it with `npm install -g upcast-cli`, or see https://github.com/YeongCheon/upcast for other installers.
2. Run `upcast profiles`. It lists the saved profiles and the YouTube channel or TikTok account behind each one, without using the network. One profile can hold both a YouTube channel and a TikTok account. Pick the profile whose `channel_title` or TikTok `username` matches what the user named; if none matches clearly, or several do, ask the user which one.
3. If there is no profile for the channel, the **user** has to sign in once with `upcast auth --profile <name>`. Add `--platform tiktok` for TikTok. Sign-in opens a browser where the user picks the account and the channel. With `UPCAST_NO_BROWSER=1` the sign-in URL is printed on stderr instead, for the user to open. Never try to complete the sign-in yourself.

## Rules

- Never ask the user for a password, API key or token. Upcast keeps its tokens in `~/.config/upcast/tokens/`; never read, copy or send those files.
- When uploading to YouTube, always pass `--expect-channel <channel ID>`. Take the ID from `upcast profiles`. If the profile is signed in to a different channel, the upload is refused with exit code 5. In that case stop and tell the user; do not switch profiles on your own.
- Upload as `--privacy private` (the default) or `unlisted` unless the user explicitly asked for public. Add `--dry-run` to show the user what would be sent when you are unsure.
- Do not retry a command that failed with exit code 2 or 5 without changing it.

## Commands

| Task | Command |
|---|---|
| Sign in (the user does this) | `upcast auth --profile <name> [--platform youtube\|tiktok]` |
| Show the signed-in channel or account | `upcast whoami --profile <name> [--platform youtube\|tiktok]` |
| List profiles (no network) | `upcast profiles` |
| Upload to YouTube | `upcast upload <video> --profile <name> --title <title> --expect-channel <id> [options]` |
| Publish to YouTube and/or TikTok | `upcast publish <video> --profile <name> --to youtube,tiktok --caption <text> [options]` |
| Processing and privacy status | `upcast status <video_id> --profile <name>` |
| Change privacy | `upcast set-privacy <video_id> private\|unlisted\|public --profile <name>` |
| Comment on your own video | `upcast comment <video_id> <text> --profile <name>` |

`upload` options:

- `--description <text>` or `--description-file <file>`
- `--tags a,b,c`
- `--privacy private|unlisted|public` (default: private)
- `--publish-at <ISO 8601 time with timezone>`, which needs `--privacy private`. The video stays private and YouTube makes it public at that time.
- `--thumbnail <image>`
- `--comment <text>`, posted only when the video is unlisted or public
- `--category <id>`, `--language <code>`
- `--synthetic` for altered or AI-generated content, `--made-for-kids`
- `--no-notify`
- `--dry-run`

`publish` options:

- `--to youtube`, `--to tiktok` or `--to youtube,tiktok`. Without `--to` it publishes to every platform the profile is signed in to, so always pass it. `--to tiktok` alone does not touch YouTube.
- `--title <title>`: the YouTube title (needed when posting to YouTube)
- `--caption <text>` or `--caption-file <file>`: the YouTube description and the TikTok caption
- `--expect-channel <id>` when posting to YouTube, `--expect-tiktok <@username>` when posting to TikTok
- `--privacy private|unlisted|public` is needed for YouTube. `--privacy-youtube` overrides it for YouTube only.
- `--privacy-tiktok public|private|friends|followers`. TikTok has no unlisted. If omitted, the user chooses in the terminal.
- `--tags`, `--thumbnail` (YouTube only), `--cover-time <seconds>` (TikTok cover frame), `--synthetic`, `--dry-run`
- `publish` has no `--publish-at`. To schedule a YouTube video, use `upload`. TikTok posts cannot be scheduled.

Before posting, TikTok shows the user its settings in the terminal and asks them to confirm. `publish` checks every platform before uploading anything. Run `upcast <command> --help` for the full list of options.

## Example

```bash
upcast profiles
# {"profiles":[{"profile":"travel",
#   "youtube":{"channel_id":"UCxxxxxxxxxxxxxxxxxxxxxx","channel_title":"Travel Diary"},
#   "tiktok":{"open_id":"...","username":"traveldiary"}}]}

upcast upload day1.mp4 --profile travel --title "Day 1 in Lisbon" \
  --description-file day1.txt --thumbnail day1.png \
  --privacy private --publish-at 2026-12-10T18:00:00+09:00 \
  --expect-channel UCxxxxxxxxxxxxxxxxxxxxxx
# stdout: {"video_id":"...","url":"...","privacy":"private","publish_at":"...", ...}

upcast status <video_id> --profile travel   # repeat until processing is finished
```

## Output

- `upload`: `video_id`, `url`, `shorts_url`, `privacy`, `publish_at`, `thumbnail`, `comment_id`, `channel_id`, `channel_title`
- `status`: `upload_status`, `processing`, `privacy`, `failure_reason`, `rejection_reason`, `url`
- `publish`: `results`, with one entry per platform. Each entry has `ok` and then either the details, or `error` and `exit_code`, or `"skipped": "declined"`.

Messages are in English. With `UPCAST_LANG=ko` they are in Korean. JSON keys never change with the language.

## Exit codes

| Code | Meaning | What to do |
|---|---|---|
| 0 | Success | Read the JSON on stdout |
| 2 | Invalid input | Fix the arguments; do not retry unchanged |
| 3 | Sign-in needed | Ask the user to run `upcast auth --profile <name>` |
| 4 | YouTube or TikTok rejected the request or could not be reached | Read stderr; retry later only if it looks temporary |
| 5 | Wrong channel or TikTok account | Stop and tell the user |
| 6 | Partial success in `publish` | Read `results`, tell the user which platforms failed and why, and rerun only those with `--to <platform>` once the cause is fixed |

# stickerbot

A small Telegram bot that does one thing: reply to a photo, GIF, or video in a
group with `/group_pack_add`, and it lands in that group's sticker pack.

## What it does

| Command | Who can use it | What happens |
|---|---|---|
| `/group_pack_add [emoji]` | group admins, plus anyone granted rights | Adds the replied-to media to the group's pack under `emoji` (default 🤖) and replies with a link |
| `/stickerator` | group admins only | Reply to someone to grant them sticker rights; reply again to take them away |
| `/start` | anyone, in private | A one-line hello — but see [the founder rule](#the-founder-has-to-press-start) |

Details worth knowing:

* **The pack belongs to the group's creator**, not to the bot, so it outlives
  the bot being removed from the group.
* Packs hold 120 stickers. When one fills up, the next one
  (`group…_2_by_yourbot`) is created automatically.
* Photos and image files become static stickers; GIFs, videos, and animations
  become video stickers. A single pack holds both.
* **Videos longer than 3 seconds** get a prompt — *"Use the first 3 seconds?"* —
  with Trim / Cancel buttons, since Telegram caps video stickers at 3 s.
* The command also works as a **caption** on the media you are sending.
* Groups not on the allowlist are ignored silently.

## Setup

1. Create a bot with [@BotFather](https://t.me/BotFather) and copy the token.
   Send BotFather `/setprivacy` → *Disable* if you want the bot to see replies
   to arbitrary messages in groups.
2. Add the bot to your group.
3. Find the group's chat ID (a negative number, usually starting `-100`) and put
   it in the allowlist.
4. <a id="the-founder-has-to-press-start"></a>**The group's creator must open
   the bot in a private chat and press Start.** Telegram only lets a bot create
   a sticker set owned by a user who has done this. If they haven't, the bot
   replies telling them to. This is a Telegram restriction, not a choice.

### Configuration

Copy `config.example.toml` to `config.toml`:

```toml
bot_token = "123456789:AA-your-token-here"
allowed_groups = [-1001234567890]
db_path = "/data/stickerbot.db"
```

Every key can also be set through the environment with a `STICKERBOT_` prefix,
which **overrides** the file — so a container needs no config file at all:

| Key | Environment variable |
|---|---|
| `bot_token` | `STICKERBOT_BOT_TOKEN` |
| `allowed_groups` | `STICKERBOT_ALLOWED_GROUPS="[-1001234567890,-1009876543210]"` |
| `db_path` | `STICKERBOT_DB_PATH` |
| `ffmpeg_path` / `ffprobe_path` | `STICKERBOT_FFMPEG_PATH` / `STICKERBOT_FFPROBE_PATH` |

Log level comes from `RUST_LOG` (default `info`).

## Running

```bash
docker run -d --name stickerbot --restart unless-stopped \
  -v stickerbot-data:/data \
  -e STICKERBOT_BOT_TOKEN=123456789:AA-your-token-here \
  -e STICKERBOT_ALLOWED_GROUPS="[-1001234567890]" \
  ghcr.io/bestfast/tg-stickermaker:latest
```

The image is multi-arch (amd64 + arm64) and carries its own ffmpeg. The SQLite
database in `/data` holds granted sticker rights and pack numbering — keep the
volume and the bot picks up where it left off. The database file itself is
created on first run; nothing needs to be seeded.

`/data` is a **named volume** on purpose. The container runs as an unprivileged
user (uid 10001) and docker copies that ownership into a fresh named volume,
whereas a host directory arrives owned by whoever created it and the bot then
fails at startup with `unable to open database file` / `Error code 14`. If you
would rather bind-mount a host path, hand it to that user first:

```bash
mkdir -p ./data && sudo chown 10001:10001 ./data
```

Or with the bundled [`docker-compose.yml`](docker-compose.yml):

```bash
cp .env.example .env    # then edit it
docker compose up -d
```

Compose reads the token and allowlist from `.env`, and refuses to start if
either is missing. `.env` is gitignored — keep it that way.

The bot uses long polling, so it needs no inbound port and no public hostname.

## Development

No Rust toolchain on your machine is needed — `dev.sh` runs cargo inside a
container, with the registry and build cache in Docker volumes:

```bash
./dev.sh build            # cargo build
./dev.sh test             # cargo test
./dev.sh clippy --all-targets -- -D warnings
./dev.sh fmt
./dev.sh --shell          # a shell in the dev container
```

Building the release image:

```bash
docker build -t stickerbot .
```

If your host's iptables `FORWARD` policy is `DROP` (common on servers with a
firewall), containers on Docker's default bridge have no network. `dev.sh`
sidesteps this by creating its own `stickerbot-net` network and a buildx builder
attached to it.

### Tests

`cargo test` covers pack naming and title truncation, config precedence and the
env-array format, the emoji argument parser, the SQLite layer, and callback
round-tripping. Three of the tests drive the real ffmpeg to check that converted
media actually satisfies Telegram's rules — VP9/WEBM, 512 px on the long side,
≤ 3 s, no audio, under the size caps. They skip themselves if ffmpeg is absent,
so CI installs it explicitly.

What tests cannot cover is the Telegram API itself: creating a pack owned by the
founder, the 120-sticker overflow, and the "founder never pressed Start" error
have to be checked against a real bot token and a real group.

## Layout

```
src/
├── main.rs          dispatcher wiring, command parsing, allowlist gate
├── config.rs        figment: TOML + STICKERBOT_* env overrides
├── db.rs            SQLite: chosen_users, pack index
├── perms.rs         admin lookup (60 s cache), founder lookup
├── media.rs         download, image → PNG/WEBP, video → VP9 WEBM
├── packs.rs         pack naming, create-or-add, overflow, error mapping
├── emoji.rs         the optional emoji argument
└── handlers/        group_pack_add, stickerator, trim_callback
```

## Out of scope

Sticker deletion, personal packs, animated (TGS) stickers, runtime allowlist
management, and webhooks. Long polling only.

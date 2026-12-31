<div align="center">

# astro-launcher-rs

**A small self-hosted Astroneer server for Linux with a web panel.**

[Getting started](#getting-started) · [Settings](#settings) · [Web panel](#web-panel) · [Development](#development)

  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/players-dark.png">
    <img src="docs/players-light.png" alt="The web panel with the server status and the list of players" width="820">
  </picture>
</div>

Runs the official Astroneer Dedicated Server in Docker. The game itself is original and
unmodified and runs through GE-Proton. A launcher written in Rust takes care of the rest:

- **Installs and updates** the game through Steam.
- **Protects your worlds.** They are saved before every stop and backed up while people play,
  with older backups thinned out to one a day and one a week.
- **Stays small.** The launcher and its panel need about 1 MB of memory, and the memory of
  an empty server can move to swap.
- **Web panel** with Steam sign-in for players, settings, worlds and backups. No database.
- **Nothing to install for players.** They join by address, as with any other server.

## Getting started

1. In `data/config/AstroServerSettings.ini` set `OwnerName` (your exact Steam name),
   `ServerName` and `ServerPassword`. If the file does not exist yet, the first start
   creates it.
2. Forward **UDP 8777** on your router to this computer.
3. Start the server:

   ```bash
   docker compose up -d --build
   docker compose logs -f
   ```

The first start downloads about 2.7 GB. The server is ready once the log says
`the server is up`. Players join at `<public IP>:8777`.

If Docker cannot find `/dev/ntsync`, remove the `devices` lines from `compose.yml`. It only
makes the game a little faster and needs Linux 6.14 or newer.

To join from the same network as the server, your router has to support NAT loopback
(hairpin NAT).

## Files

| Directory | Contents |
|---|---|
| `data/config` | settings of the game (`AstroServerSettings.ini`, `Engine.ini`) and the launcher (`Launcher.ini`) |
| `data/saves` | worlds |
| `data/backups` | backups of the worlds |

Everything else in `data` can be deleted while the server is stopped and is created again.

## Settings

Edit the `.ini` files only while the server is stopped (`docker compose down`), because
the game rewrites them while it runs. It may also drop values that equal its defaults.
The web panel takes care of this for you.

| `AstroServerSettings.ini` | Meaning |
|---|---|
| `MaximumPlayerCount` | number of players, 8 at most |
| `ActiveSaveFileDescriptiveName` | world to load: the part of the file name before `$` |
| `DenyUnlistedPlayers` | `True` = whitelisted players only |
| `AutoSaveGameInterval` | seconds between autosaves |
| `MaxServerFramerate`, `MaxServerIdleFramerate` | ticks per second with and without players |

- When you change `OwnerName`, also set `OwnerGuid=0`.
- The port is set in `Engine.ini` and twice in `compose.yml`.
- The launcher fills in `PublicIP`, `Port` and an empty `ConsolePassword`.

| `Launcher.ini` | Default | Meaning |
|---|---|---|
| `BackupMinutes` | 30 | minutes between backups while people play, 0 = off |
| `KeepAllHours` | 24 | keep every backup this long |
| `KeepDailyDays` | 14 | then keep the last backup of each day |
| `KeepWeeklyWeeks` | 8 | then keep the last backup of each week |
| `UpdateOnStart` | True | update the game when the container starts |
| `IdleMinutes` | 1 | free the memory of an empty server after this long, 0 = off |

The age of backups is counted from the latest one, so none of them expire while nobody
plays. The latest backup of each world is always kept.

## Web panel

Status, players, log, game commands, settings and backups that can be restored,
downloaded or deleted. Admins sign in through Steam. The panel is off while `WEB_URL`
is empty.

1. `cp .env.example .env`, then `docker compose up -d`
2. Open <http://localhost:8080> and sign in. The panel turns you away and shows your
   SteamID.
3. Add it to `WEB_ADMINS` in `.env` and run `docker compose up -d` again.

<table><tr>
<td>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/backups-dark.png">
    <img src="docs/backups-light.png" alt="Backups that can be restored, downloaded or deleted">
  </picture>
</td>
<td>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/settings-dark.png">
    <img src="docs/settings-light.png" alt="Game settings, including the choice of the world">
  </picture>
</td>
</tr></table>

To reach the panel from elsewhere, point a tunnel (such as Cloudflare Tunnel) at
`http://localhost:8080` and set `WEB_URL` to its `https://` address. Do not forward
port 8080 on your router. Admins can read the server password and download worlds.

Restoring a backup backs up the current state of that world first.

A new world is created at the next start, which then takes about half a minute longer.
Its name can only use plain English letters, digits and punctuation.

## Empty server

The game slows down to 3 ticks per second by itself. After `IdleMinutes` without
players the launcher also moves its memory to swap, ideally zram. The server keeps
running and stays listed, and the memory comes back when somebody joins. This needs
swap and regular (rootful) Docker.

## Development

```bash
cargo test
cargo test -- --ignored   # needs the internet
cargo fmt --check && cargo clippy --all-targets -- -D warnings
```

## Credits

Released under the [MIT licence](LICENSE). Third-party licences are in
[`THIRD_PARTY_LICENSES`](THIRD_PARTY_LICENSES).

This is an unofficial project. It is not affiliated with or endorsed by System Era
Softworks, the makers of Astroneer.

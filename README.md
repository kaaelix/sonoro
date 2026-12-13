# Sonoro

## Client (Windows)

Run `launch.bat`, choose `1. Connect Server`, and enter the server IP.
No Rust, compiler, or `assets.db` required.
In-game, open the server list and pick `Local Server`.

## Client (Android)

Use [SonoroLauncher](https://github.com/kaaelix/sonorolauncher) (`Android 8.0+`, `arm64-v8a`, requires Shizuku or Root).
Choose `Connect Server` (enter server IP or proxy link) or `Local Server` (`Solo` / `Co-op` on-device) and tap `Start`.
In-game, open the server list and pick `Local Server`.

## Host (Windows)

Put `launch.bat` in an empty folder or the repo folder, run it, and choose `2. Local Server` (`Solo` or `Co-op`).
Downloads server files, `assets.db`, MSVC Build Tools, Rust, and Python if missing.

## Host (Linux)

```sh
./start-private-server.sh --host 0.0.0.0 --public-host <IP>
./stop-private-server.sh
```

## Ports

- `5500/tcp` login / config / GM panel
- `8080/tcp` proxy
- `13100/udp` game (KCP)
- `1080/tcp+udp` SOCKS5 (optional)

## GM Panel

In-game, open `Notices` (`Announcements`) from the pause menu to open the GM panel signed in to your UID.
To use a browser instead, click `Copy key` in the in-game panel, open `http://<IP>:5500/gm` (or `http://127.0.0.1:13101/gm` on the host), and enter your UID and key.
Hosts can set `GM_ADMIN_PASSWORD` to sign in with `Admin`.

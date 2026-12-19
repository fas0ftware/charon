# Charon

![Version](https://img.shields.io/badge/version-0.6.1-blue)
![Rust](https://img.shields.io/badge/rust-1.75%2B-orange)
![TLS](https://img.shields.io/badge/TLS-rustls%200.23-informational)
![License](https://img.shields.io/badge/license-MIT-green)

**Charon carries files across your own network**, from the laptop to a phone
or the other way round, without a cloud service, an account or a cable. It
prints a link and a QR code; the link is secret (128 random bits), works
**once** (or as many times as you say), **ends after 10 minutes**, and is
served over **TLS**. When everything has been downloaded, Charon exits.

```
$ charon send "Tatil fotoğrafları.zip" rapor-2026.pdf
TLS certificate (this machine's): SHA-256 04:E4:F6:17:83:8F:64:B6:44:D4:…
Sharing 2 file(s), 483.0 KB, for 10 min; each can be downloaded 1 time(s).

  (QR code)
https://192.168.1.10:8765/811f14d1752cf611e677bea6169cc59f/

22:52:10 +03  192.168.1.23 downloaded Tatil fotoğrafları.zip (3.0 KB)
22:52:14 +03  192.168.1.23 downloaded rapor-2026.pdf (480.0 KB)
Done: everything was downloaded.
```

A folder goes as one `.zip`, built on the fly (nothing is written to disk):

```
$ charon send "Ödev klasörü"
Sharing 1 file(s), 500.5 KB for 10 min; each can be opened 1 time(s).
  Ödev klasörü.zip holds 2 file(s); 1 link(s) or special file(s) left out
```

A folder of 4 GB or more, or of 65 535 files and folders or more, goes as ZIP64 (up to
250 000 entries); a smaller one stays in the classic format, which every unzip tool reads.

| Phone, downloading (`charon send`) | Phone, sending to the laptop (`charon receive`) |
|---|---|
| ![Download page](docs/send.png) | ![Upload page, dark theme](docs/receive-dark.png) |

## The window: `charon app`

No terminal needed: `charon app` opens a window on this computer (127.0.0.1)
where you drop files, optionally write a note, pick how long and how often, and
press **Share**. The QR code, the link and what has been received appear in
the window; **Stop sharing** ends it at once. Files wait in a private folder in
`$XDG_RUNTIME_DIR` (memory, `0700`) that is removed when the window closes.

| Pick | Share |
|---|---|
| ![Charon window: two files picked and an empty note](docs/app-pick.png) | ![Charon window: QR code, link, the note received and a photo waiting](docs/app-share.png) |

The window's API only answers requests with an `X-Charon: 1` header and a
local `Host`, so a web page you visit cannot add files or start a share
through your browser.

## Use

```sh
charon send FILE...            # share files: scan the QR code with the phone
charon receive                 # a page where the phone can send files to ~/Downloads/Charon
charon receive ~/Inbox --uploads 1   # ... into ~/Inbox, and stop after one file
charon send --text -           # a note shown once: type it, Ctrl+D (stays out of your shell history)
echo "$WIFI_PASSWORD" | charon send --text - photo.jpg   # a note next to files
charon app                     # the window (127.0.0.1:8766)
charon fingerprint             # this machine's certificate fingerprint
```

| Option | Default | |
|---|---|---|
| `--minutes N` | 10 | the link ends after N minutes (at most a day) |
| `--downloads N` | 1 | `send`: how often each file can be downloaded; an interrupted download does not count |
| `--uploads N` | no limit | `receive`: exit after N files |
| `--max-size SIZE` | 2G | `receive`: largest file accepted (`500M`, `2G`; decimal units) |
| `--port N` | 8765 | another free port if this one is taken |
| `--bind ADDRESS` | all | listen on one address only |
| `--http` | off | no TLS; only on a network you trust completely |

## How it protects the files

- **A secret link.** The URL path holds 128 random bits from the system
  generator, compared in constant time. Every other URL answers *404*, and
  after **30 requests with a wrong link** the share closes itself: someone on
  the network may be guessing.
- **A note is never in the page.** `--text` keeps it in memory only; the page
  shows a *Show* button and the note is fetched when it is pressed, so a chat
  app's link preview or a crawler that opens the page cannot use it up. Once
  shown, it is gone (`--downloads` times).
- **Short-lived.** The link stops working after `--minutes` or once every file
  was downloaded `--downloads` times, and the program exits. Nothing keeps
  listening in the background.
- **TLS.** Charon makes a self-signed certificate for this machine on first
  use (`~/.local/share/charon`, `0600`), keeps it, and makes a new one when the
  machine's address is not in it (a laptop moves between networks). A phone's
  browser warns once about an unknown certificate; the SHA-256 Charon prints
  is what the browser shows under the certificate details. On a home network
  this stops anyone on the same Wi-Fi from reading the files on their way.
- **No leaks of the link.** `Referrer-Policy: no-referrer`, a strict
  Content-Security-Policy (no inline script, nothing from other sites),
  `no-store`, no framing.
- **Uploads cannot touch other files.** The name a browser sends is reduced
  to its last part, letters, digits and a few signs (`../../.bashrc` becomes
  `bashrc`), and the file is created with `O_EXCL`: an existing file or
  symlink is never replaced (`photo (1).jpg` instead). Uploads go to a hidden
  `.part` file first and appear only when complete, owner-only (`0600`).
  Oversized uploads are refused before a byte is stored.
- **A small server.** One request per connection, headers capped at 16 KiB,
  bodies only with a `Content-Length`, read and write timeouts. Built on
  rustls 0.23 with *ring*; no web framework.

## Install

```sh
git clone https://github.com/fas0ftware/charon && cd charon
cargo build --release
install -m 0755 target/release/charon ~/.local/bin/
```

Without a local Rust toolchain:
`docker run --rm -v "$PWD":/src -w /src rust:1-slim cargo build --release`.
A firewall has to let the port in (`sudo ufw allow 8765/tcp`, or the port you
choose).

## Tests

```sh
cargo test        # 18 tests
cargo clippy --all-targets -- -D warnings
```

Unit tests for the HTTP parser (limits, garbage, percent decoding), names
(path tricks, header injection, Turkish letters), unique file creation next to
a symlink, the download counter, closing on expiry or guessing, and the
certificate (kept, renewed for a new address, private). Integration tests run
the real server on 127.0.0.1: a one-time download over plain HTTP and over TLS
(checked against the certificate), a file name with HTML in it, uploads with
`../` in the name, a duplicate, an oversized one, a missing length and a cut
body, and 30 wrong links. CI also shares a file over TLS with `curl` and runs
`cargo audit`.

## Roadmap

- ~~`charon send --text`~~: done in 0.2.
- ~~A folder as one `.zip`, streamed~~: done in 0.4.
- ~~Folders of 4 GB or more (ZIP64)~~: done in 0.6.
- Picking a folder in `charon app`.
- ~~Local time in the log~~: done in 0.5, read from the system's own zone file.

## Changelog

- **0.6.1** – The certificate always names 127.0.0.1 and ::1, so a run on this machine alone no longer replaces the certificate your phone already trusts.
- **0.6.0** – Folders of 4 GB or more: past the classic limits (4 GB, 65 535 entries) the folder's `.zip` is written as ZIP64, still streamed and with its exact size known up front. Smaller folders give the same bytes as before. Checked with a 4.8 GB folder whose last file starts past 4 GB: `unzip -t` and Python's `zipfile` read it without errors. Up to 250 000 entries.
- **0.5.0** – The log shows local time (`22:52:10 +03`, summer time included). Charon reads the system's zone file (`$TZ` or `/etc/localtime`) itself: no time-zone crate, no libc call; if the file cannot be read it stays UTC.
- **0.4.0** – `charon send FOLDER`: a folder goes as one `.zip`, built while it downloads. Nothing is written to disk; entries are stored, not compressed, so the exact size is known up front and the browser shows real progress. Names stay UTF-8 (Turkish letters intact), symlinks are never followed (left out and counted), a file that shrinks mid-download fails the download instead of giving a broken archive. Limit: under 4 GB and 65 535 entries.
- **0.3.0** – `charon app`: a window to pick files, write a note and share with the QR code on screen, live progress, stop button. Also a CSS fix: the `hidden` attribute was overridden by the button style.
- **0.2.0** – `charon send --text TEXT` (or `--text -` from standard input): a note shown once behind a *Show* button, never written to disk and never part of the page itself; can go next to files. PEM files are read with rustls-pki-types (rustls-pemfile is unmaintained).
- **0.1.0** – One-time, expiring TLS links for files with a QR code; an upload page the other way round.

## License

[MIT](LICENSE)

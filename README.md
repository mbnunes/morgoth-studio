# MorgothStudio

A cross-platform desktop GUI for MongoDB, written in Rust with [egui](https://github.com/emilk/egui).
Its workflow is modeled on classic MongoDB GUIs: a connection tree, dockable tabs, a query bar,
and Tree / Table / JSON result views.

Runs on **Windows, Linux, macOS and FreeBSD / GhostBSD** from the same source. It renders with
OpenGL (`glow`) and uses rustls for TLS, so it needs no OpenSSL or GTK at runtime.

## Features

- **Connection Manager**: saved connections with tabs for Server (standalone, replica set,
  `mongodb+srv`), Authentication (SCRAM-SHA-1/256, X.509, LDAP/PLAIN), SSL/TLS, Advanced options
  and URI (generate a URI or import one). Includes *Test Connection*. Passwords are saved only
  when you tick the option; otherwise you are prompted when connecting.
- **Tree**: connections → databases → collections/views → indexes, loaded lazily, with a
  filter box. The context menu opens collection/aggregate/shell tabs and adds or drops
  databases, collections and indexes. Renaming a collection also works there.
- **Collection tab**: *Query*, *Projection*, *Sort*, *Skip* and *Limit* fields that accept
  mongo shell syntax (`{ _id: ObjectId("…"), when: { $gt: ISODate("2024-01-01") }, name: /^a/i }`)
  as well as Extended JSON. Also: paging, total count, timing, Explain, and cancelling a running
  query.
- **Result views**: Tree (key / value / type), Table (one column per top-level field) and
  JSON, with type colours.
- **CRUD**:
  - insert one or many documents (an array inserts many);
  - edit a whole document;
  - edit one field (`$set`) or remove it (`$unset`);
  - duplicate or delete documents;
  - copy documents as shell syntax or Extended JSON.
- **Aggregate tab**: pipeline editor with syntax highlighting.
- **Shell tab**: runs JavaScript through `mongosh` (found in `PATH`, or set
  `MORGOTHSTUDIO_MONGOSH`). Shortcut: Ctrl+Enter. Keeps a history.
- Dark and light themes, plus zoom.

## Building

```sh
cargo build --release
./target/release/morgothstudio
```

Needs Rust ≥ 1.88.

| OS | System packages to build |
|----|--------------------------|
| Debian/Ubuntu | `libxkbcommon-dev libgl1-mesa-dev libx11-dev libwayland-dev` |
| Fedora | `libxkbcommon-devel mesa-libGL-devel libX11-devel wayland-devel` |
| FreeBSD/GhostBSD | `pkg install rust libxkbcommon mesa-libs libX11` |
| macOS / Windows | none |

## Releases

Pushing a tag `vX.Y.Z` runs `.github/workflows/release.yml`, which publishes a GitHub release with:

| File | Platform |
|------|----------|
| `morgothstudio-vX.Y.Z-linux-x86_64.tar.gz` | Linux, glibc ≥ 2.35 (Ubuntu 22.04+) |
| `morgothstudio-vX.Y.Z-amd64.deb` | Debian/Ubuntu 22.04+ |
| `morgothstudio-vX.Y.Z-windows-x86_64.zip` | Windows 10/11 |
| `morgothstudio-vX.Y.Z-freebsd-x86_64.tar.gz` | FreeBSD 14+/GhostBSD (`pkg install libxkbcommon mesa-libs libX11`) |
| `SHA256SUMS.txt` | checksums |

```sh
git tag v0.1.0 && git push origin v0.1.0
```

## Tests

```sh
cargo test --workspace                       # unit tests
MORGOTH_TEST_URI=mongodb://127.0.0.1:27017 \
  cargo test -p morgoth-core --test integration   # against a real server
```

## Layout

```
crates/morgoth-core   MongoDB logic, no UI (profiles, URI, shell-syntax/EJSON parser, queries, CRUD, mongosh)
crates/morgoth-app    the egui application (binary: morgothstudio)
```

## Icon

`assets/morgothstudio.svg` is the original artwork: the Iron Crown with three Silmarils, shaped as
a database cylinder, before the three peaks of Thangorodrim. The other files in `assets/` are
generated from it:

- PNGs at 16–1024 px;
- `morgothstudio.ico`, embedded in the Windows `.exe` by `build.rs`;
- `morgothstudio.icns` for the macOS bundle;
- `morgothstudio.desktop` for Linux/BSD menus.

The window icon is embedded in the binary on every platform.

## Configuration files

Saved connections are kept in `connections.json` in the platform config directory:

- Linux/BSD: `~/.config/morgothstudio`
- macOS: `~/Library/Application Support/org.MorgothStudio.MorgothStudio`
- Windows: `%APPDATA%\MorgothStudio\MorgothStudio\config`

Saved passwords go in a separate `secrets.json`. On Unix it gets mode 0600. It is **not**
encrypted.

Set `MORGOTHSTUDIO_CONFIG_DIR` to use another location. Set `MORGOTHSTUDIO_LOG=debug` to get logs.

## Known limitations / roadmap

- **Shell**: needs an external `mongosh`. When it runs, the connection string (including the
  password) is passed on its command line. An embedded JS engine is planned as a fallback.
- **Not yet available**: SSH tunnels, import/export (JSON/CSV), a visual query builder, and
  OS-keyring storage for passwords.

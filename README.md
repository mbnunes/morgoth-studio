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
| `morgothstudio-vX.Y.Z-freebsd14-amd64.pkg` | FreeBSD 14.x: `pkg add ./morgothstudio-…pkg` (pulls in its dependencies) |
| `morgothstudio-vX.Y.Z-freebsd15-amd64.pkg` | FreeBSD 15.x / GhostBSD |
| `morgothstudio-vX.Y.Z-freebsd{14,15}-x86_64.tar.gz` | the bare FreeBSD binary (`pkg install libxkbcommon libglvnd libX11 libXcursor libXi libXrandr wayland`) |
| `morgothstudio-port-vX.Y.Z.tar.gz` | the finished FreeBSD port, ready to submit (see below) |
| `SHA256SUMS.txt` | checksums |

```sh
git tag v0.1.0 && git push origin v0.1.0
```

### FreeBSD / GhostBSD port

The port lives in `packaging/freebsd/databases/morgothstudio` (`USES=cargo`, sources from the
GitHub tag). The FreeBSD packages are built from it with `make package`, so what is published is
exactly what the ports tree would build. `packaging/freebsd/build-port.sh VERSION OUTDIR` fills in
`Makefile.crates` and `distinfo`, then runs `stage-qa`, `check-plist`, `package` and `portlint`.
Set `LOCAL_SOURCE=$PWD` to try it on the working tree before tagging.

To submit a new version, unpack `morgothstudio-port-vX.Y.Z.tar.gz` into `databases/morgothstudio`
of a ports checkout and send it to the FreeBSD Bugzilla (new port: *Ports & Packages → Individual
Port(s)*). For GhostBSD, open a pull request against `ghostbsd/ghostbsd-ports`.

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

On Unix the directory is kept at mode 0700 and the files at 0600. `connections.json` never
contains passwords — a password typed inside a connection string is moved out of it on save.

## Security

- **Saved passwords** ("Save password") go to the operating system's credential store:
  Windows Credential Manager, macOS Keychain, or the Secret Service (GNOME Keyring, KWallet,
  KeePassXC…) on Linux and FreeBSD.
- When no credential store is running, they go to `vault.json`, encrypted with
  XChaCha20-Poly1305 under a key derived from a **master password** with Argon2id (64 MiB,
  3 passes). The master password is never stored; forgetting it loses only the saved passwords.
- Passwords that version 0.1.0 kept in plain text (`secrets.json`, or inside a saved URI) are
  moved to the safe store on first start, and the plain-text file is overwritten and deleted.
- **Shell**: the connection string reaches `mongosh` through an environment variable, never its
  command line, so other local users cannot read it with `ps`. The script text itself is still an
  argument: avoid typing secrets (e.g. `createUser({pwd: …})`) on multi-user machines.
- LDAP (PLAIN) authentication is refused without TLS on remote servers, since it would send the
  password in clear text. The connection editor warns about unencrypted remote connections and
  disabled certificate checks, including ones set through "Extra URI options".
- Release binaries come with `SHA256SUMS.txt` and signed build provenance:
  `gh attestation verify <file> -R mbnunes/morgoth-studio`.

Set `MORGOTHSTUDIO_CONFIG_DIR` to use another location. Set `MORGOTHSTUDIO_LOG=debug` to get logs.

## Known limitations / roadmap

- **Shell**: needs an external `mongosh`. An embedded JS engine is planned as a fallback.
- **Not yet available**: SSH tunnels, import/export (JSON/CSV) and a visual query builder.

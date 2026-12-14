# RV

顶部「注册」提供 Python StateChart 流程图、邮箱文本导入及执行记录。
设置 → Python 环境可选择已有 uv 或安装 uv，并准备注册依赖。
恢复沿用原检查点，是否能继续由引擎检查。
详见 [注册模块与运行环境](docs/registration-workflow.md)。

设置 → [USB 隧道](docs/remote-maintenance.md) 可安装运行环境、导入配置并选择 USB 手机。只有手动开启后才允许远程访问。

<img src="assets/app-icon.png" width="128" height="128" alt="RV app icon" align="right">

A native desktop VNC viewer written in Rust with [GPUI](https://www.gpui.rs/). Direct RFB (RFC 6143) connections, address-book chrome, and a session toolbar inspired by RealVNC Classic Viewer / Connect Viewer — original branding, not a RealVNC product.

Design proposal: [RV Agent CLI](docs/agent-cli-design.md), exposing shop operations as tools for AI agents.

The `rv-cli` binary provides JSON shop tools, local message summaries and incremental
queries, explicit sync, and idempotent reply/offer commands. Build it independently
with `cargo build -p rv-cli --locked`; `rv-cli schema` lists the commands and
`rv-cli schema messages.send` describes one tool. It uses the existing RV data
directory (`RV_DATA_DIR` or per-command `--data-dir PATH`) and never starts a second
TaskWorker. See the [Agent skill](skills/rv-cli/SKILL.md) for bounded reads, cursors,
and write-result handling.

## Features

- Address book with search, labels, list/grid views, desktop previews, and recents
- Light / dark / system appearance
- Session window with pinned or auto-hide toolbar, F8 menu, and connection info
- TrollVNC App shortcuts: real icons, click to open, right-click close/restart/remove, searchable `+` picker, and saved drag ordering. Requires the matching TrollVNC App-control extension; see [protocol and usage](docs/app-control-protocol.md).
- Fit / 1:1 (scrollable) / stretch scaling and full screen
- Mouse (left/middle/right, vertical + horizontal wheel), keyboard, Ctrl+Alt+Del and extra keys (Ctrl/Alt/Win/Tab/Esc/Caps — Caps toggles the remote caps-lock)
- Each stationary left click independently selects a random minimum hold of 60–200 ms before release; longer presses and drags keep their normal timing. Pointer events stay ordered while keyboard and framebuffer processing continue.
- After a successful TrollVNC clipboard transfer and dispatching Ctrl/Cmd+V, RV schedules a 900–1100 ms long press and then a 100–120 ms tap near the last left-click position (at most two framebuffer pixels of offset). Durations use bounded Gaussian variation; the sender’s per-press 60–200 ms minimum may extend the short tap. No previous click means no extra touches. Explicit clicks, scrolling, other key input, focus loss, overlays and disconnect cancel the remaining sequence and release a pressed touch. Clipboard acknowledgement does not verify text insertion.
- Reconnect from the disconnect / error overlay
- Clipboard sync (Latin-1, per RFB)
- VNC Auth, Tight / ZRLE / TRLE / Raw encodings
- Mac Screen Sharing / Apple Remote Desktop (ARD) login using the **Username** and **Password** fields in connection properties. ARD encrypts credentials, but requires no legacy VNC password setting on the Mac. Use **Let server choose**; **Always on** still requires VeNCrypt session TLS.
- VeNCrypt TLS: `TLSVnc` / `TLSNone` (anonymous TLS, TigerVNC's default) via OpenSSL, `X509Vnc` / `X509None` via rustls with WebPKI roots. `Let server choose` picks encryption automatically when the server offers nothing else
- Remembered passwords encrypted in the local application data directory

## Build

```bash
cargo run -p rv-app --release
```

Connect to a local server such as TigerVNC, TightVNC, x11vnc, QEMU, or `rustvncserver` on `127.0.0.1:5900`, or pass a target on the command line:

```bash
rv 10.0.0.8          # port 5900
rv pi.local:1        # display 1 → port 5901 (numbers below 100 are displays)
rv pi.local::5901    # explicit port
rv [2001:db8::1]:2   # IPv6
```

## Keyboard shortcuts

| Address book | | Session | |
| --- | --- | --- | --- |
| ⌘N | New connection | F8 | Session menu |
| ⌘F | Search | ⇧⌘F | Full screen |
| ⌘L | Toggle list / grid | ⌘W | Close window |
| ⌘I | Properties | | |
| ⌘D | Duplicate | | |
| ⌘B | Toggle sidebar | | |
| ⌘, | Preferences | | |
| ↩ / ⌫ | Connect / delete selected | | |

Ctrl / Alt / ⌘ are forwarded to the remote desktop while a session has focus.

## Tests

```bash
cargo fmt --all -- --check
python3 scripts/check-ui-style.py
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

CI runs these checks and builds the app on macOS, Linux, and Windows, each on
x86_64 and ARM64 native runners. It runs for pull requests and pushes to `main`
or `master`, and can also be started manually.

The UI tests render and dispatch keyboard/mouse events through GPUI's test
platform, without native windows, a display server, or a GPU. They use temporary
address books and an in-memory VNC peer, covering form validation and saving,
busy controls, search, keyboard forwarding, pointer mapping, and cursor restoration.
Run just these tests with:

```bash
cargo test -p rv-app --locked offscreen_
```

A mock RFB server for manual testing lives in `crates/rv-session/examples/mock_server.rs`:

```bash
RV_MOCK_SIZE=1280x800 RV_MOCK_RECTS=8 cargo run -p rv-session --example mock_server 127.0.0.1:5999
RV_DATA_DIR=/tmp/rv-scratch cargo run -p rv-app -- 127.0.0.1:5999
```

`RV_DATA_DIR` overrides the data directory on every platform. On Windows the
default directory is `data` beside `rv.exe` (for example, `D:\RV\data\rv.sqlite3`),
independent of the shortcut working directory. macOS and Linux retain their
platform application-data directories; macOS uses
`~/Library/Application Support/app.RV.rv/rv.sqlite3`.
No existing database is moved or imported automatically.

To preview file transfer without an iPhone, start the local TightVNC 1.x fixture
with an existing folder as its remote root:

```bash
mkdir -p /tmp/rv-file-fixture
cargo run -p rv-session --example tight_file_server -- /tmp/rv-file-fixture 127.0.0.1:5999
cargo run -p rv-app -- 127.0.0.1:5999
```

Open the folder button in RV's session toolbar. Select local files and click
**Upload**, or select remote files and click **Download**. Command-click or
Shift-click to select multiple items. Selected files enter a serial transfer
queue with per-item progress, errors, and **Retry**. The queue scrolls when there are many
items and collapses after all queued jobs succeed. Click the Name, Size, or
Modified column heading to sort that pane; no file search is provided.
The arrow button in
the session toolbar opens a native file picker for a single upload. Downloads
are saved in the folder shown on the left. If a destination name exists, choose
**Skip**, **Rename**, or **Replace** before the batch starts. Replacement first
transfers to a temporary name, verifies it, then replaces the original.
Each pane has Back, Up, and an editable path. Right-click a file to copy its
name or path, inspect its details, upload or download it, rename it, or delete it after a
confirmation. Each pane also has a compact **New folder** action. Delete is
permanent, and folders must be empty.
In full screen, hover over the small top-edge handle to reveal **Exit full screen**,
or press Shift-Command-F.
Enable File Transfer in TrollVNC settings and apply the change to offer this extension. The fixture runs
only on localhost and keeps uploads inside the folder passed to it.
TrollVNC 3.2-278 or newer advertises its own file-management capability after
RV requests it. Remote Delete, Rename, and New folder are available only when that
capability is received; older TightVNC servers retain list, upload, and
download. TrollVNC confines management operations to its file-transfer root
and rejects symlink traversal through parent folders.
TrollVNC 3.2-283 adds a negotiated Photos capability. The file-transfer window
switches between filesystem **Files** and the PhotoKit-backed **Photos** list.
The Photos header can filter the list to an iOS photo album; pages show 12
images with compact thumbnails.
**Upload to Photos** stages an image, checks its SHA-256 on the device, imports
it through PhotoKit, and verifies the new asset ID. Remote image context menus
can import an existing file. Imported assets retain their source filenames.
**Download original** exports the selected asset
to a temporary remote file and transfers it through TightVNC. PhotoKit access
requires the TrollVNC RootHide package and a real iOS device.
Local **Upload to Photos**, drop, and paste enqueue original images directly.
The **更新照片信息** action updates selected local JPEG/PNG originals in place:
GPS and destination timezone from the phone’s IP location, terrain altitude from Open-Meteo, and Software
from the current App’s stored iOS fingerprint. It creates no permanent copies and
does not upload. The dialog also applies a shared date/hour rule (default: original date −1 day,
then +8 hours), without user-configurable time controls. Missing timestamps use
batch-start computer time converted to UTC before adjustment, then converted to
the location timezone with date-specific DST. All three EXIF offset tags match
the adjusted local time; GPS timestamps remain UTC. Fallback times advance by
a cumulative random 20–60 seconds between photos. The compact dialog uses the
standard component progress bar. Other capture
metadata and compressed pixels are preserved.
See [photo metadata updates](docs/photo-processing.md).

The Photos context menu labels this action **Download** and offers **Delete…**
when the server advertises photo deletion. Deletion uses PhotoKit, moves the
asset to Recently Deleted, and requires iOS confirmation in the VNC window.
With a server that advertises batch deletion, use Command-click to toggle
photos or Shift-click to select a range on the current page, then choose
**Delete (N)**. Up to 50 selected assets go through one PhotoKit change request.
Drag one or more files from your file manager into the File transfer window,
or copy files there and press **Ctrl+V** (also **Cmd+V** on macOS) in RV. In
Files mode they upload to the current remote folder; in Photos mode supported
PNG/JPEG/HEIC/HEIF images upload to the photo library. Folders and unavailable
files are skipped. Same-name files use the existing skip/rename/replace dialog.
Pasting into a path or rename field continues to edit text instead of uploading.

Uploads send bounded bursts of 8 KiB packets, with a small network backlog so
keyboard input and cancellation remain responsive. Multi-file queues advance
at a 16 ms cadence. Uploads to Photos refresh the visible album once after the
queue finishes, including partially successful batches; individual imports
still refresh immediately. Photos jobs use adaptive polling from 25 to 200 ms.

The network reader resumes as soon as decoder queue space becomes available, including without keyboard input. Compressed network chunks and decoded rectangles use bounded queues to limit accumulated work; refresh requests are paced using complete framebuffer-update replies.

The protocol implementation currently handles uncompressed TightVNC file lists
and data. Cancelling an in-progress download requires reconnecting before the
next download, because TightVNC's file frames have no transfer identifier.
Uploads are first checked against a fresh remote listing and the expected
size. TrollVNC 3.2-285 also exposes a SHA-256 query; RV checks both uploads and
downloads and reports **SHA-256 verified** only when the digests match. A
mismatched download is removed before local replacement. Older servers can
only confirm file size and the uploaded name. **Sent · unverified** means the final
verification has not completed.

`tests/fixtures/libvncserver_file_fixture.c` is a localhost harness for
checking against LibVNCServer itself. On macOS, with a host build of
LibVNCServer installed:

```bash
LIBVNCSERVER_PREFIX="$(brew --prefix libvncserver)"
clang -I "$LIBVNCSERVER_PREFIX/include" tests/fixtures/libvncserver_file_fixture.c \
  tests/fixtures/photo_library_fake.c ../TrollVNC/src/FileManagement.c \
  -L "$LIBVNCSERVER_PREFIX/lib" -lvncserver -o /tmp/rv-libvncserver-file-fixture
RV_LIBVNCSERVER_FIXTURE=/tmp/rv-libvncserver-file-fixture \
  cargo test -p rv-session tight_file_roundtrip_with_real_libvncserver_when_available
```

This test checks real file listing, download, upload, SHA-256 verification,
atomic replacement, folder creation, rename, deletion, symlink escape rejection, and the Photos
list/import/export protocol with a fake PhotoKit backend
without an iOS device. The archive in `TrollVNC/lib-simulator` targets iOS
Simulator and cannot be linked into a macOS executable.

To test Mac authentication locally:

```sh
RV_MOCK_ARD=1 cargo run -p rv-session --example mock_server 127.0.0.1:5999
```

Connect to `127.0.0.1:5999` with username `test-user` and password `test-password`
(or set `RV_MOCK_USERNAME` / `RV_MOCK_PASSWORD` on the server). The mock offers
`ARD, 33, 36, 35`, decrypts and validates both credentials, and rejects incorrect
logins. ARD mode takes precedence over `RV_MOCK_TLS`. Automated TCP tests cover
accepted/rejected logins, missing credentials, desktop frames, and input after
authentication; malformed DH parameters and credential byte limits have unit tests.

## macOS packaging

Package a release build with:

```bash
cargo build --release -p rv-app --locked
python3 scripts/package-macos.py \
  --binary target/release/rv --output target/release/RV.app
```

Pass `--identity "$RV_SIGN_IDENTITY"` to sign with a Developer ID identity;
without it the bundle is ad-hoc signed.

## Local storage

Device configuration, preferences, VNC passwords, screen-unlock passwords and
backup-derived App metadata use SQLite (`rv.sqlite3` in the RV data directory).
No old JSON configuration or password file is read or migrated. Each credential
row contains an AES-256-GCM authenticated blob with a random nonce, bound to its
connection ID. The application's encryption key remains fixed in the executable;
anyone with both the binary and database can recover credentials. RV uses no OS
keychain. Editing connection settings leaves a saved password untouched unless a
replacement is entered.

App cards come exclusively from ZXTouch snapshot backups and use the real IDFV
as the primary key. Repeated synchronization links an existing object; baselines
and snapshots without valid IDFV do not create cards. Shared tags/notes and
Bundle-specific business text are searchable through SQLite FTS5. Phone GUID is
independent of IDFV and remains unset until the phone interface supplies it.
See [the interface alignment checklist](docs/zxtouch-interface-alignment.md).

Offline App tasks run on the RV host through Bundle-specific HTTP strategies in
`rv-business`, using encrypted account credentials read from a selected phone
snapshot. They have no phone/session dependency and do not launch or restore an
App. Task outcomes, credential rotations and card projections commit together in
SQLite. An unknown refresh outcome prevents automatic replay. Phone-side profile
and session-supplement code only serves credential extraction and explicit backup
restoration; it never executes business requests. Current Vinted operations cover
session checks, inbox queries, unread statistics, explicit token refresh and
paginated product/order synchronization.

Vinted owns two local cache tables: `vinted_products` and `vinted_orders`. Each
row keeps the App IDFV, platform record ID, business JSON and retrieval time;
orders also keep bought/sold direction. FTS5 indexes support local searches. Money,
state flags and additional business fields stay in the JSON rather than a second
domain model. Repeated queries update the same row, and failed pagination leaves
the previous cache intact. Missing records are not inferred to be deleted.

Shop details provide product/order browsing, search and a default-off 15-minute
schedule. Only schedule settings persist; interval clocks exist in memory while
RV runs. Restarting RV starts a new interval and never catches up missed runs.
Business requests execute on the host without a phone connection.

The product contract comes from observed responses in the local Vinted research.
The Orders module supplies the native gateway route, sold/purchased filters and
`my_orders`/`pagination` response model. Order synchronization has fixture tests;
the live server response has not yet been verified.

The existing assistant stores drafts in SQLite (`assistant.db`). Preview caches
and user-exported screenshots remain image files.

## Layout

| Crate | Role |
| --- | --- |
| `rv-core` | Connection models, address book, keysyms, prefs |
| `rv-session` | Tokio RFB session, framebuffer, VeNCrypt |
| `rv-business` | Host-side offline HTTP tasks and Bundle strategies |
| `rv-app` | GPUI UI |

macOS is the primary target. Linux and Windows should compile via GPUI.

## License

[MIT](LICENSE) © 2026 Max Lv

### 手机通知与紧凑工具栏

会话工具栏新增 Home、PNG 截图复制/保存、手机通知面板，以及已建立连接断线后的自动重连。通知默认自动接收，可暂停和手动刷新；显示 SpringBoard 采集的最近 100 条记录。需要同时更新 TrollVNC RootHide 包以加载通知适配器，旧服务器会显示“不支持”。这是收到的通知缓存，不是完整通知中心历史。详见 [协议与限制](docs/app-control-protocol.md#home-and-phone-notifications)。

### 手机工作助手

会话工具栏右侧「助手」打开商品草稿、图片、常用文案和通知侧栏。草稿使用 SQLite 自动保存；可向手机剪贴板发送文案、将图片导入手机相册，再在 Vinted 内选择、粘贴和发布。切换手机 App 不影响本地工作内容。详见 [模块与技术实现](docs/work-assistant-implementation.md)。

Windows 安装包与 GitHub 发布流程见 [Windows 构建与发布](docs/windows-release.md)。

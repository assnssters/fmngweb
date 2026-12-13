# WinMNG

WinMNG là trình quản lý máy qua web, backend Rust: quản lý file, tiến trình,
terminal PTY/ConPTY, Remote Desktop, module và relay HTTP/WebSocket. HTML, CSS
và thư viện giao diện được nhúng trong binary; máy đích không cần Rust, Python
hay file giao diện đi kèm. Module và dữ liệu người dùng được lưu riêng.

## Chạy nhanh

Lấy binary đúng hệ điều hành/kiến trúc từ artifact của
[workflow build](.github/workflows/build.yml). Trên Linux:

```sh
chmod +x ./winmng
./winmng --setpass 'mat-khau-it-nhat-8-ky-tu'
./winmng
```

Windows, trong Command Prompt:

```bat
winmng.exe --setpass "mat-khau-it-nhat-8-ky-tu"
winmng.exe
```

Mở `http://localhost:8765` hoặc `http://IP-may:8765`. Mặc định manager bind
`0.0.0.0:8765`; dùng `--host 127.0.0.1` nếu chỉ truy cập từ máy hiện tại.
Xem các cờ bằng `winmng --help` (Linux: `./winmng --help`).

Khi chưa có mật khẩu, chạy tương tác sẽ hỏi tạo mật khẩu; chạy nền có form
thiết lập tại `/login`. Có thể đọc mật khẩu từ dòng đầu của file bằng
`--reg-pass-once-file PATH`; lệnh này không tự xóa file. Các lệnh đặt mật khẩu
cập nhật hash rồi thoát; khởi động lại server để áp dụng mật khẩu mới.

Trang đăng nhập/thiết lập có nút sáng/tối và chọn ngôn ngữ ở góc dưới bên
phải. Lựa chọn được lưu trong trình duyệt và dùng chung với các trang quản
lý; màn hình thấp có thể cuộn xuống để dùng các nút mà không che form.

### Cài bằng installer

Chạy riêng [Build installers](.github/workflows/installers.yml) trong Actions,
rồi tải artifact đúng x64/ARM64. Linux dùng `.sh` chứa sẵn binary musl tĩnh:

```sh
sh winmng-2.0.0-linux-x64.sh --check
sh winmng-2.0.0-linux-x64.sh --yes --prefix "$HOME/.local"
```

Tải trọn file trước khi chạy; installer kiểm tra Linux/kiến trúc, checksum
và khả năng chạy trước khi cài. Không cần libc riêng trên máy đích. Bỏ
`--prefix` để dùng `/usr/local` khi root, `~/.local` khi user thường; binary
ở `<prefix>/bin/winmng`. Dữ liệu `~/.winmng` được giữ khi cập nhật/gỡ.

Windows dùng `.msi`, yêu cầu admin, cho chọn thư mục cài; **Add to PATH** và
**Install service** bật sẵn. Service `WinMNG` tự chạy bằng LocalSystem với
dữ liệu tại `%ProgramData%\WinMNG`; chạy console vẫn dùng `%USERPROFILE%\.winmng`.
Đổi mật khẩu service trong Command Prompt admin rồi khởi động lại:

```bat
winmng.exe --root "%ProgramData%\WinMNG" --setpass "mat-khau-it-nhat-8-ky-tu"
sc.exe stop WinMNG
sc.exe start WinMNG
```

Mở terminal mới sau khi đổi PATH. Chi tiết build/gỡ và tùy chọn nằm trong
[Linux installer](installer/linux/README.md) và [Windows MSI](installer/windows/README.md).

## Dữ liệu và cấu hình

Dữ liệu mặc định ở `~/.winmng` (Windows: `%USERPROFILE%\.winmng`).
`--root PATH` chỉ đổi thư mục dữ liệu, không đổi nguồn giao diện đã nhúng.
Luôn dùng cùng root cho lệnh đổi mật khẩu, reset ID và chạy server:

```sh
./winmng --root /path/to/data --setpass 'mat-khau-it-nhat-8-ky-tu'
./winmng --root /path/to/data --host 127.0.0.1 --port 8765
```

Giữ cả thư mục dữ liệu khi cập nhật binary hoặc chuyển máy, gồm `pass.hash`,
`winmng_client_id.txt`, `config.json`, `modules/` và trạng thái relay. Có thể
trỏ `--root` về dữ liệu project cũ; hash Werkzeug scrypt/PBKDF2-SHA256 được
hỗ trợ. `--reset-id` tạo ID ngẫu nhiên mới rồi thoát.

`config.json` được tạo mặc định khi thiếu, đọc lại khi khởi động và giới hạn
64 KiB. File đã có được giữ nguyên; trường chưa khai báo dùng mặc định.

| Cấu hình | Mặc định / cách dùng |
| --- | --- |
| `host`, `port` | `0.0.0.0`, `8765` cho manager |
| `relay_port` | `8766` khi chạy `--relay` |
| `server` | `null`; URL relay để manager kết nối ra |
| `terminal_home` | `null` tương đương `~`; thư mục PTY bắt đầu |
| `http` | `protocol: "http"`, `cert_path: null`, `key_path: null` |
| `remote_desktop` | `backend: "auto"`, `fps: 25`, `quality: 70`, `scale: 0.7`, `allow_input: false` |
| `relay.token` | `null`; token đăng ký relay tùy chọn |

Host/port ưu tiên **CLI → biến `HOST`/`PORT` → JSON**. `--server` ưu tiên
trường `server`. Chỉnh file rồi khởi động lại; Settings lưu HTTP/HTTPS,
bánh răng trong Remote lưu cấu hình Remote. Lỗi nặng được in ra terminal và
ghi vào `<root>/winmng.log`; log được làm rỗng khi khởi động và xóa khi thoát sạch.

Để bật HTTPS, chuẩn bị certificate và private key PEM khớp nhau:

```sh
./winmng --protocol https --tls-cert /path/to/fullchain.pem --tls-key /path/to/privkey.pem
```

Các cờ này ghi đè mục `http`; đường dẫn tương đối tính từ thư mục dữ liệu.
Settings kiểm tra certificate/key trước khi lưu. WebSocket dùng WSS khi
truy cập qua HTTPS.

## Relay

Cùng binary chạy được ở hai đầu; dùng thư mục dữ liệu riêng cho từng vai:

```sh
# Máy relay public, mặc định HTTP port 8766:
./winmng --root /path/to/relay-data --relay
# Máy được quản lý, đã đặt mật khẩu với cùng root này:
./winmng --root /path/to/client-data --outbound-only --server http://relay.example.com:8766
```

Mở trang `/` của relay, bấm **Connect** rồi đăng nhập bằng mật khẩu manager
của máy đó. URL máy có dạng `/winmng/<id>/web/`; HTTP và WebSocket được chuyển
tiếp, cookie đăng nhập tách theo từng máy. Máy được quản lý chỉ cần kết nối
ra ngoài; `--outbound-only` dùng endpoint loopback riêng. Bỏ cờ này nếu muốn
truy cập manager trực tiếp trong LAN đồng thời với relay.

Relay hỗ trợ HTTPS bằng các cờ TLS ở trên; `--server` phải dùng URL với đúng
giao thức và port. Nếu dùng token đăng ký, đặt cùng `relay.token` ở hai đầu
hoặc dùng `WINMNG_RELAY_TOKEN` khi JSON chưa đặt token. Token này độc lập với
mật khẩu manager. Với CA riêng, máy khách đặt
`WINMNG_RELAY_CA_CERT=/path/to/ca.pem`; trình duyệt cũng cần tin CA tương ứng.

Trạng thái relay ở `<root>/svtwinmng/svtwinmng_state.json`; đổi bằng
`--state-file PATH` hoặc `SVTWINMNG_STATE` (CLI ưu tiên). Giữ file này khi
chuyển relay. Không đưa token, mật khẩu hoặc dữ liệu riêng vào Git/artifact.

## Các mục trên web

| Mục | Chức năng |
| --- | --- |
| Task Manager (`/`) | CPU, RAM, mạng và danh sách tiến trình có tìm kiếm/lọc/sắp xếp |
| File Manager (`/file_manager`) | Duyệt, sửa, upload/download, nén/giải nén; hỗ trợ Unicode và HTTP Range |
| Console (`/shell`) | Terminal PTY/ConPTY, tab độc lập, phím phụ và bàn phím mobile |
| Remote Desktop (`/monitor`) | Xem/điều khiển desktop đang có, clipboard và âm thanh khi nền tảng hỗ trợ |
| Module Store (`/module_store`) | Duyệt repository, chọn phiên bản, cài/gỡ module thành tab trên drawer; vẫn nhận JSON/ZIP |
| Settings (`/settings`) | Ngôn ngữ, sáng/tối, cỡ chữ terminal và cấu hình HTTP/HTTPS |

Ngôn ngữ, theme và cỡ chữ 8–32 px lưu riêng trong trình duyệt. File Manager
stream dữ liệu, phân trang danh sách và hiển thị lỗi trong dialog; FIFO,
socket và thiết bị đặc biệt bị từ chối. Trên Linux/Termux dùng đường dẫn
`/...` bản địa. Quyền thao tác phụ thuộc tài khoản chạy server.

Các tab có thể mở hộp chọn đường dẫn trên server bằng
`await window.WinMNGFiles.pick({mode: 'file', path: '/thu-muc'})`.
`mode` nhận `file`, `directory` hoặc `any` (mặc định); `path` là thư mục
ban đầu, bỏ trống để mở danh sách ổ/root của server. Hộp chọn có tạo file,
tạo thư mục, đổi tên và upload. Bấm file để đánh dấu; bấm thư mục để vào
trong rồi chọn thư mục hiện tại. Chỉ nút **Select** trả kết quả
`{path, name, isDirectory}`; đóng hoặc **Cancel** trả `null`. Đường dẫn
thuộc máy chạy server, giữ nguyên UTF-8 và cú pháp Linux/Windows. Trong
iframe module cùng origin, lời gọi tự mở hộp chọn ở trang cha.

**Terminal:** bắt đầu ở `terminal_home`. Nhiều người xem cùng đầu ra nhưng
chỉ một kết nối điều khiển từng tab; **Take control** chuyển quyền. Các tab
khác vẫn hoạt động độc lập. Thanh phím mobile bám viewport/bàn phím ảo, hỗ trợ
giữ Ctrl/Alt, nhấn giữ phím điều hướng, IME tiếng Việt, emoji và paste.

**Remote:** tắt **View only / Chỉ xem** trong bánh răng của Remote để điều khiển
(mặc định chỉ xem). Khi chỉ xem, con trỏ nhỏ có gạch chéo bên dưới, bàn phím,
chuột và gửi clipboard bị chặn; thu phóng vẫn hoạt động. Tuỳ chọn lưu qua
`remote_desktop.allow_input` hiện có (ngược với View only). Hai người có thể
cùng xem/điều khiển. Điện thoại dùng thao tác
bàn rê chuột, chạm để click, hai ngón để cuộn/zoom; PC hỗ trợ kéo thả, wheel
và Ctrl+wheel để zoom. Keyboard mở/ẩn bàn phím; thanh bên có phím tắt và Fit.

Bộ mã hóa JPEG/Raw được nhúng. H.264, H.265/HEVC và AV1 cần FFmpeg có
encoder tương ứng trên host và WebCodecs trên trình duyệt. Trong Settings
của Remote, chọn codec, **Encoder** CPU/GPU và **Preset** riêng của encoder:
CPU dùng libx264/libx265 (ultrafast đến placebo), libaom-av1 (0–8); GPU
hỗ trợ NVIDIA NVENC (p1–p7), Intel QSV (veryfast đến veryslow), AMD AMF
(speed/balanced/quality) và Linux VAAPI (preset mặc định của driver).
Auto ưu tiên encoder CPU; preset Auto dùng mặc định nhanh của encoder.
Preset CPU chậm có thể vượt giới hạn thời gian/hàng đợi khi desktop lớn;
trường hợp đó dùng preset nhanh hơn hoặc JPEG.
Danh sách dựa trên encoder được biên dịch trong FFmpeg; GPU còn cần đúng
phần cứng/driver và quyền truy cập. Lỗi khởi tạo/mã hóa/giải mã tự chuyển
về JPEG và hiển thị lý do. Encoder/preset lưu riêng trong trình duyệt,
không đổi cấu hình host. WebCodecs thường cần HTTPS hoặc localhost.
Video chỉ giữ một ảnh đang mã hóa/chờ xác nhận; khi trình duyệt hoặc relay
chậm, ảnh kế tiếp lấy từ desktop hiện tại. H.264/H.265 dùng packet AVI có
độ dài rõ ràng trong pipe FFmpeg để không giữ ảnh cũ chờ lần capture sau;
giao thức trình duyệt vẫn nhận từng ảnh Annex-B như trước.
Linux tự dò Wayland,
X11 rồi GPU/DRM; không tạo desktop ảo. Cần quyền truy cập desktop/display:
X11 cần FFmpeg có `x11grab`, `DISPLAY`/Xauthority và XTEST; Wayland tùy
compositor, `grim`, `wtype`, `wl-copy`/`wl-paste`. GPU/DRM cần FFmpeg có
`kmsgrab` và quyền truy cập `/dev/dri`; có thể chỉ xem được hình.

Trên Windows, `--admin` yêu cầu UAC. Manager đã elevated tự thử LocalSystem,
giữ thư mục dữ liệu và fallback Administrator khi thất bại; tài khoản thường
giữ quyền hiện tại. MSI có tùy chọn cài service. Android/Termux có thể hạn chế
`/proc` và các thao tác hệ thống; bản Linux musl không thay bản Android.

**Module:** manifest tự định nghĩa HTML/file phụ, input/toggle, nút hành
động, args và tải binary theo `$os`, `$arch`, `$exe`; không có module mẫu hay
nút start/stop chung. **Install package** nhận `.json` hoặc `.zip` tối đa
128 MiB; ZIP chứa `manifest.json` ở gốc hoặc trong một thư mục bao ngoài.
Nếu khai báo `entry`, file đó phải tồn tại trong gói.
Trường trong `ui.fields` có `type: "file"`, `"directory"` hoặc `"folder"`
hiển thị ô đường dẫn kèm nút **Browse** gọi hộp chọn File Manager;
`folder` tương đương `directory`. Giá trị đã chọn lưu như chuỗi qua cơ chế
lưu cấu hình hiện có; hủy không đổi giá trị. HTML GUI cũng có thể gọi
`WinMNGFiles.pick()` trực tiếp rồi gán `result.path` vào input của mình.

**Update ZIP** yêu cầu cùng ID và module đã dừng. Cập nhật giữ
`module_config.json`, dữ liệu đã có trong `data/` và file cũ không có trong
gói mới; nên lưu dữ liệu lâu dài trong `data/`. Gói lỗi hoặc module có
symlink/file đặc biệt bị từ chối cập nhật.

**Module Store:** dán URL repository vào ô tìm kiếm rồi tải danh mục.
Repository có thể là HTTP(S) static site, Cloudflare Worker, file JSON trực
tiếp hoặc URL GitHub được hỗ trợ. Danh mục và package được tải bởi server,
không cần CORS ở repository. Danh sách nguồn lưu riêng trong trình duyệt.
Chọn phiên bản trước khi cài/cập nhật; server kiểm tra ID, phiên bản gói và
phiên bản hiện đang cài để từ chối thao tác cũ/xung đột. Cập nhật giữ dữ liệu
như Update ZIP. Sau khi cài, module xuất hiện dưới nhóm tab động trong drawer;
nhóm mặc định luôn giữ Terminal, Remote, Task Manager và các mục tích hợp.
Có thể kéo cạnh drawer hoặc dùng phím mũi tên trên tay nắm để đổi chiều rộng.
`/app_modules` và các API cũ tiếp tục hoạt động. Xem [modules/README.md](modules/README.md)
về định dạng repository và module QEMU cài riêng.

## Build từ source

Linux/Termux cần Rust stable hỗ trợ edition 2024 và C compiler cho TLS:

```sh
./build.sh
# Hoặc chọn target đã có compiler/linker phù hợp:
rustup target add x86_64-unknown-linux-musl
./build.sh x86_64-unknown-linux-musl
```

Windows chỉ cần cài Rust bằng rustup. Với lần cài mới, có thể chọn GNU từ đầu
bằng `rustup-init.exe -y --default-host x86_64-pc-windows-gnu --default-toolchain stable --profile minimal`.
Mở Command Prompt mới rồi chạy:

```bat
build.bat
```

`build.bat` mặc định x64 GNU, tự chuẩn bị Rust GNU và LLVM-MinGW portable
đã ghim SHA-256; lần đầu cần Internet. Compiler cache ở
`%LOCALAPPDATA%\WinMNG\toolchains`, không cần Visual Studio/admin và không đổi
PATH hệ thống. Có sẵn MSVC/SDK thì có thể chọn
`build.bat x86_64-pc-windows-msvc` hoặc `build.bat aarch64-pc-windows-msvc`
(ARM64 cần Clang); MSVC bật `+crt-static`.

Hai script build release với `--locked`, chép binary ra gốc project, giữ
cache và không tự chạy server. Linux mặc định target native của `rustc`;
`CARGO_TARGET_DIR` đổi chỗ cache. Build trực tiếp bằng
`cargo build --release --locked` cho binary trong `target/release/`.
Release dùng ThinLTO và strip symbols theo `Cargo.toml`.

CI tạo bốn artifact, mỗi artifact chỉ chứa binary:

| Hệ điều hành | x64 | ARM64 |
| --- | --- | --- |
| Linux (musl) | `x86_64-unknown-linux-musl` | `aarch64-unknown-linux-musl` |
| Windows (MSVC, CRT tĩnh) | `x86_64-pc-windows-msvc` | `aarch64-pc-windows-msvc` |

Các job target build và kiểm tra linkage; checks Rust/Node chạy riêng.
Cross-build thành công không có nghĩa đã kiểm chứng runtime trên máy đích.

## Bảo trì và kiểm tra

Các mục tích hợp ở `src/features/`; `build.rs` tự đăng ký mục có `mod.rs`.
Khung chung ở `src/ui/`; tài nguyên đi qua `src/assets.rs`. Giữ file client
nguồn và build lại sau khi sửa HTML/CSS. Hướng dẫn agent ở [AGENTS.md](AGENTS.md),
nhật ký thay đổi ở [UPDATE.md](UPDATE.md).

Các lệnh kiểm tra JavaScript/trình duyệt bên dưới dùng Node.js 22 trở lên.

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
node --test tests/*.test.cjs
cargo build --release --locked
node tests/standalone_smoke.cjs ./target/release/winmng
# Cần Chromium; đặt CHROMIUM nếu tên executable khác mặc định:
node tests/browser_smoke.cjs ./target/release/winmng
# Login/setup: trang và asset nhúng qua fixture file, 72 bố cục và nút thật:
node tests/public_ui_browser_smoke.cjs ./target/release/winmng
# Bố cục mobile trên Chromium, dùng trang/asset nhúng và fixture file:
node tests/mobile_layout_browser_smoke.cjs ./target/release/winmng
# HTTPS cần openssl; các smoke dùng dữ liệu tạm:
node tests/https_smoke.cjs ./target/release/winmng
node tests/relay_smoke.cjs ./target/release/winmng
```

Khi thử thủ công, dùng home hoặc `--root` tạm. Chép binary cần giữ ra ngoài
`target/` trước khi `cargo clean`; giữ nguyên thư mục dữ liệu người dùng.

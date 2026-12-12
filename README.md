# WinMNG — Rust

Backend được viết bằng Rust: quản lý file, tiến trình, terminal PTY/ConPTY,
module, điều khiển Windows và chuyển tiếp HTTP/WebSocket. Không cần Python,
virtualenv, Flask hoặc chương trình C++ phụ trợ. Giữ giao diện và tài nguyên
client gốc; sửa JavaScript cho đường dẫn Linux, bàn phím tiếng Việt và hiển thị
dữ liệu an toàn. HTML/CSS được nhúng vào binary khi build; MiniJinja render
trực tiếp các template đã nhúng.

## Build và chạy

Linux/Termux cần Rust stable hỗ trợ edition 2024 và C compiler cho thư viện
TLS. Trên Windows chỉ cần cài Rust bằng rustup; script chuẩn bị phần còn lại.

```sh
./build.sh
./winmng --setpass 'mat-khau-moi'
./winmng
```

Windows dùng Command Prompt thông thường:

```bat
build.bat
winmng.exe --setpass "mat-khau-moi"
winmng.exe
```

Nếu chưa cài Rust, tải `rustup-init.exe` từ rustup.rs rồi chạy lệnh dưới
để chọn GNU ngay từ đầu, không cần trình cài Visual Studio:

```bat
rustup-init.exe -y --default-host x86_64-pc-windows-gnu --default-toolchain stable --profile minimal
```

Mở Command Prompt mới sau khi cài Rust rồi chạy `build.bat`.

Hai script chạy `cargo build --release --locked`, dùng profile gọn trong
`Cargo.toml` và chép binary về gốc project (`winmng` hoặc `winmng.exe`). Có
thể gọi bằng đường dẫn từ thư mục khác. Script giữ cache Cargo cho lần build
sau và không tự khởi động server. Binary ở gốc project vẫn chạy được sau khi
dọn `target/`.

Linux/Termux mặc định build cho host của `rustc`; Windows mặc định dùng
`x86_64-pc-windows-gnu` kể cả khi Rust đã cài là MSVC. Có thể truyền
**một Rust target**:

```sh
./build.sh x86_64-unknown-linux-musl
```

```bat
build.bat x86_64-pc-windows-gnu
```

Cần cài Rust target và compiler/linker phù hợp trước khi chọn target khác.
Linux/Termux mặc định dùng target bản địa; bản Linux musl độc lập dùng như
CI cần chọn target musl và cấu hình toolchain tương ứng, xem bên dưới. Thư
mục build dùng `CARGO_TARGET_DIR` nếu có, còn lại là `target/` trong project.
Script truyền rõ target và thư mục build nên không dùng `build.target` hoặc
`build.target-dir` từ Cargo config.

`build.bat` gọi `build-windows.ps1` bằng Windows PowerShell có sẵn. Lần đầu,
script tự lấy Rust GNU qua rustup và LLVM-MinGW portable đã ghim phiên bản,
kiểm tra SHA-256 trước khi giải nén vào `%LOCALAPPDATA%\WinMNG\toolchains`.
Thư viện TLS `ring` có mã C nên vẫn cần compiler trong quá trình build;
compiler này được tải tự động, không cần tự cài Visual Studio, MSVC,
Windows SDK hoặc MinGW, không cần quyền Administrator và không đổi PATH
của hệ thống. Lần đầu cần Internet; cache compiler và Cargo được dùng lại.
Binary mặc định là Windows x64, chạy trên Windows ARM64 qua giả lập x64.

Nếu đã có bộ công cụ MSVC/SDK phù hợp, vẫn có thể chọn
`build.bat x86_64-pc-windows-msvc` hoặc
`build.bat aarch64-pc-windows-msvc` (ARM64 cần Clang như CI). Script thêm
`+crt-static` vào `RUSTFLAGS`. Nếu đã đặt `CARGO_ENCODED_RUSTFLAGS`, hãy bỏ
biến này trước khi chạy vì nó có quyền ưu tiên cao hơn `RUSTFLAGS`.
Workflow phát hành tiếp tục dùng bốn target Linux musl/Windows MSVC hiện có.

Vẫn có thể build trực tiếp bằng `cargo build --release --locked` để lấy
binary trong `target/release/` (Windows: `winmng.exe`). Có thể chép riêng
binary ra thư mục bất kỳ rồi chạy; không cần chép HTML/CSS hoặc cài Cargo/Rust trên máy đích.
Các file HTML/CSS trong repository vẫn được giữ để chỉnh sửa và nhúng lại ở
lần build tiếp theo.

## Cấu trúc các mục trong source

Mỗi mục tích hợp nằm trọn trong `src/features/`:

| Thư mục | Mục trên web |
| --- | --- |
| `dashboard/` | Task Manager (`/`) |
| `files/` | File Manager (`/file_manager`) |
| `shell/` | Console (`/shell`) |
| `monitor/` | Remote Desktop (`/monitor`) |
| `modules/` | App Modules (`/app_modules`) |
| `settings/` | Settings (`/settings`) |

Thư mục chứa `mod.rs` đăng ký route và metadata menu, `backend.rs` nếu có
backend, cùng HTML của mục đó. `build.rs` tự tìm các thư mục có `mod.rs`
và nhúng template/tài nguyên. Xoá một thư mục mục trong **source**, rồi
build lại: route, API, template và menu của mục đó đều bị loại bỏ, không
cần sửa danh sách đăng ký ở chỗ khác. Nếu bỏ Dashboard, `/` chuyển tới mục
còn lại đầu tiên. Nếu bỏ toàn bộ, trang chung báo chưa có mục nào.

Đây là các mục tích hợp lúc biên dịch; `modules/` trong thư mục dữ liệu
người dùng vẫn là nơi chứa module JSON đã cài và không bị thay đổi.
Xoá source không thay đổi dữ liệu, mật khẩu hoặc cấu hình đã lưu.
Binary đã build giữ nguyên chức năng cho tới khi được thay bằng bản mới.

`src/ui/document.html` là khung HTML chung; `base.html` là header/drawer
chung cho các mục; `public.html` dùng cho trang lỗi. Tạo trang mới
bằng `{% extends 'base.html' %}` với các block `section_name`, `container_class`
và `content`; header và tiêu đề tự hiển thị `WinMNG` cùng tên mục.
Login giữ form/màu sắc gốc, có chọn ngôn ngữ ở phía trên và dùng `login.css`
riêng. Login, 404 và lỗi khác dùng ngôn ngữ và tài nguyên local; thông báo
lỗi được escape trước khi hiển thị.
Tiện ích file/process dùng chung nằm trong `src/common/` để các mục không
phụ thuộc lẫn nhau. Dữ liệu cấu hình của mục bị bỏ vẫn được giữ để có thể
build lại mục đó sau này.

Dữ liệu có thể thay đổi mặc định nằm tại `~/.winmng` (Windows:
`%USERPROFILE%\.winmng`). `--root PATH` đổi **thư mục dữ liệu** chứa `pass.hash`,
ID client, `config.json`, `modules` và trạng thái relay; không đổi nguồn
template đã nhúng. Các file dữ liệu đã có được giữ nguyên khi khởi động lại.

Khi chạy với thư mục dữ liệu mới, server tự tạo `config.json` như sau:

```json
{
  "host": "0.0.0.0",
  "port": 8765,
  "relay_port": 8766,
  "server": null,
  "terminal_home": null,
  "http": {
    "protocol": "http",
    "cert_path": null,
    "key_path": null
  },
  "remote_desktop": {
    "backend": "auto",
    "fps": 25,
    "quality": 70,
    "scale": 0.7,
    "allow_input": false
  },
  "relay": {
    "token": null,
    "advertise": null,
    "heartbeat_secs": 20
  }
}
```

File cấu hình đã có được đọc và giữ nguyên; trường chưa khai báo dùng giá trị
mặc định. File phải là JSON hợp lệ và không vượt 64 KiB. `terminal_home` đặt
thư mục khởi đầu cho PTY; mặc định `~`. Với địa chỉ/port,
ưu tiên lần lượt là cờ `--host`/`--port`, biến `HOST`/`PORT`, rồi `config.json`.
`--server` ưu tiên hơn trường `server`; `relay_port` dùng ở chế độ `--relay`.
Chỉnh file rồi khởi động lại server để áp dụng.

Terminal tự tìm shell mặc định của tài khoản trên máy. Nếu shell là `sh`,
terminal ưu tiên Bash; nếu không khởi chạy được shell đã chọn, thử Bash rồi
`sh`. Tab mới hiển thị tên thông thường, không gắn nhãn Admin. Lịch sử cuộn
cố định 3.500 dòng mỗi tab; điều khiển cảm ứng tự hoạt động khi ứng dụng
terminal bật mouse input, còn lại dùng thao tác cuộn terminal bình thường.
Cỡ chữ có thể đổi ngay trên trang Console, được lưu riêng trong trình duyệt.
Khi nhiều máy mở cùng một tab terminal, chỉ một kết nối có quyền gửi phím và
đổi kích thước PTY; các kết nối còn lại xem chung đầu ra. Bấm **Take control**
để chuyển quyền điều khiển. Đóng kết nối điều khiển sẽ giải phóng quyền,
không đóng tiến trình terminal đang chạy.
Quyền này chỉ áp dụng riêng cho từng tab terminal; hai người có thể thao tác
đồng thời trên hai tab terminal khác nhau. Remote desktop cho phép hai người
cùng xem và điều khiển khi bật **Allow input**, không cần lấy quyền terminal.

**Settings → HTTP / HTTPS** chọn giao thức server và đường dẫn certificate,
private key dạng PEM. Đường dẫn tương đối tính từ thư mục dữ liệu `--root`.
HTTPS yêu cầu certificate và key khớp nhau; Settings kiểm tra trước khi lưu,
không gửi nội dung private key ra trình duyệt. Khởi động lại để đổi listener;
các phiên WebSocket dùng WSS khi mở trang qua HTTPS. Relay cũng đọc mục `http`
này trong cấu hình riêng của nó. Có thể ghi đè bằng `--protocol http|https`,
`--tls-cert PATH`, `--tls-key PATH`. Dùng certificate có chuỗi tin cậy phù hợp
với trình duyệt và máy kết nối tới relay.

Remote tự tìm backend capture đang hoạt động; trên Linux thử desktop
Wayland, X11 rồi GPU/DRM khi các đường trước không dùng được. Provider đã
capture thành công được dùng chung cho bàn phím, chuột và clipboard; GPU/DRM
chỉ có hình ảnh nếu hệ thống không cung cấp đường input tương ứng.
Giao diện không có lựa chọn backend và bỏ qua lựa chọn cũ của trình duyệt.
`remote_desktop.backend` (`auto`, `x11`, `wayland`, `gpu`, `windows`) và
`--remote-backend` vẫn hỗ trợ cấu hình thủ công để tương thích; mặc định `auto`.
FPS, JPEG quality và scale được giới hạn khi đọc cấu hình. `allow_input`
mặc định là `false`. Chỉnh capture, input và chất lượng trong hộp bánh răng
ngay trong tab **Remote desktop**. Các tùy chọn này được lưu vào `config.json`;
các trường cấu hình cũ không còn dùng vẫn được giữ trong file đã có.

Settings của Remote có lựa chọn mã hoá **JPEG**, **Raw**, **H.264**,
**H.265/HEVC** và **AV1**, cùng giải mã tự động/ưu tiên phần cứng/ưu tiên
phần mềm trên trình duyệt. JPEG và Raw hoạt động bằng binary độc lập; Raw
giữ nguyên pixel nhưng dùng nhiều băng thông hơn. Codec video cần `ffmpeg`
trong PATH của máy được điều khiển, có encoder tương ứng, và WebCodecs trên
trình duyệt kết nối. Lựa chọn không được hỗ trợ sẽ bị vô hiệu hoá; client
quay về JPEG khi không khởi tạo hoặc giải mã được video. WebCodecs thường
yêu cầu HTTPS hoặc localhost; khi truy cập HTTP qua LAN có thể dùng JPEG/Raw.

Trên điện thoại, vùng Remote hoạt động như bàn rê chuột: kéo một ngón để rê,
chạm một ngón để click trái, chạm hai ngón để click phải, kéo hai ngón
lên/xuống để cuộn. Chụm/tách hai ngón để thu phóng; thanh bên có thanh chỉnh
zoom và **Fit**. Trên máy tính, **Ctrl + lăn chuột** thu phóng tại con trỏ.
Chạm hai lần rồi giữ và kéo để kéo thả bằng chuột trái.
Trên PC, chuột trái/phải/giữa, kéo thả, giữ nhiều nút và lăn chuột được gửi
tới desktop theo vị trí con trỏ; nhả nút hoặc mất focus sẽ giải phóng nút
đang giữ. Bật **Allow input** trong Settings của Remote để điều khiển.

Thanh bên Remote kiểu noVNC có năm nút Settings/Keyboard/Zoom/Fullscreen/
hiện-ẩn phím tắt. Kéo tay nắm để đổi vị trí theo chiều dọc hoặc chuyển thanh
sang cạnh còn lại; bấm tay nắm để thu gọn/mở lại. Thanh bên tự nhích lên khi
hai hàng phím tắt mở phía dưới. Audio và hướng dẫn nằm trong Settings.
Hai hàng phím tắt nhỏ, nền trong mờ nằm phía dưới màn hình; phím lên nằm ngay
trên phím xuống. Cuộn ngang vùng phím để dùng các phím bổ sung.
Khi rê con trỏ xuống đáy màn hình đang zoom, nội dung cuộn lên đủ để đáy
desktop hiện ngay phía trên hàng phím, tránh che vùng thao tác.
Ctrl/Alt/Shift giữ trạng thái tới lần bấm tiếp theo để ghép với phím khác;
phím điều hướng, Delete và Backspace hỗ trợ nhấn giữ. Các nút điều khiển
không tự mở/đóng bàn phím ảo. Nút Keyboard điều khiển bàn phím, kể cả trong
chế độ toàn màn hình trên điện thoại; thanh phím bám phía trên bàn phím khi
mở, xoay hoặc phóng to. Trong Settings của Remote,
**Show shortcut keys** bật/tắt hai hàng phím dưới và lưu trên trình duyệt.

`relay.token` là token đăng ký tùy chọn dùng chung giữa relay và agent;
không đưa token thật vào Git.

Remote desktop capture và điều khiển màn hình có sẵn trên máy; không tạo
màn hình ảo X11, Wayland hoặc chạy lệnh startup. Trên Linux, chạy manager
trong môi trường có `DISPLAY` hoặc `WAYLAND_DISPLAY`/`XDG_RUNTIME_DIR`
của desktop cần truy cập. Capture Wayland dùng `grim` khi compositor hỗ trợ.
Chuột, bàn phím và clipboard X11 dùng giao thức X11/XTEST trực tiếp bằng Rust,
không cần `xdotool` hoặc `xclip`. Server X11 phải bật extension XTEST và cho
phép tài khoản chạy manager truy cập display/Xauthority. Wayland vẫn tuân theo
quyền của compositor và các công cụ `wtype`, `wl-copy`/`wl-paste` khi có.

Để tiếp tục dùng mật khẩu, ID và module của project cũ, chỉ định cùng thư mục
dữ liệu cho mọi lệnh, ví dụ `./winmng --root /path/to/fmngweb --port 8765`.
Hash Werkzeug dạng scrypt và PBKDF2-SHA256 được hỗ trợ. Khi chưa có mật
khẩu, cấu hình bằng:

```sh
./target/release/winmng --setpass 'mat-khau-moi'
# Hoặc đọc dòng đầu từ file:
./target/release/winmng --reg-pass-once-file /path/to/password.txt
# Dùng thư mục dữ liệu riêng:
./winmng --root /path/to/data --setpass 'mat-khau-moi'
./winmng --root /path/to/data --port 8765
```

`--setpass` cập nhật hash rồi thoát; khởi động lại server để dùng mật khẩu mới.
`--admin` yêu cầu quyền quản trị qua UAC trên Windows. Quyền của các thao tác
file/tiến trình/terminal tuân theo tài khoản chạy server. Trên Windows, manager
đang chạy với quyền Administrator sẽ tự thử chuyển sang **LocalSystem**;
user thường tiếp tục chạy bằng tài khoản hiện tại, không tự bật UAC. Lệnh
quản lý mật khẩu/reset ID giữ hành vi hiện có. Khi chuyển sang SYSTEM, thư
mục dữ liệu, môi trường và thư mục làm việc gốc được giữ lại, không chuyển
cấu hình sang profile SYSTEM. Nếu chính sách Windows chặn chuyển quyền,
manager ghi lỗi và tiếp tục bằng Administrator. Không cài service hoặc
scheduled task tự khởi động; Linux không dùng cơ chế chuyển quyền này.

## Chuyển tiếp

Một binary phục vụ cả manager và relay:

```sh
# Máy chủ public, mặc định port 8766 trong chế độ relay:
./target/release/winmng --relay
# Máy được quản lý:
./target/release/winmng --outbound-only --server https://relay.example.com
```

Mở `/` trên relay để xem danh sách; truy cập `/winmng/<id>/web/` để đăng nhập
vào máy tương ứng. `--reset-id` tạo ID mới rồi thoát. Trạng thái relay mặc định
là `<thư mục dữ liệu>/svtwinmng/svtwinmng_state.json`; `--state-file` hoặc
`SVTWINMNG_STATE` đổi đường dẫn. Dùng `--root /path/to/fmngweb` hoặc
`--state-file /path/to/old/svtwinmng_state.json` để tiếp tục đọc trạng thái cũ.

Máy được quản lý chỉ cần kết nối ra relay, không cần mở port/router/NAT.
`--outbound-only` chỉ tạo endpoint loopback riêng để relay chuyển tiếp; web
relay hiển thị máy ONLINE và nút **Connect**. Bấm Connect, đăng nhập bằng mật
khẩu của máy đó rồi mở **Remote desktop**. Mỗi máy giữ ID, dữ liệu và cookie
đăng nhập riêng. Nếu muốn đồng thời truy cập manager trực tiếp trong LAN,
bỏ `--outbound-only` và đặt host/port như bình thường.

Ví dụ relay HTTPS với certificate đã có (đường dẫn chỉ là ví dụ):

```sh
./winmng --root /path/to/relay-data --relay --protocol https \
  --tls-cert /path/to/fullchain.pem --tls-key /path/to/privkey.pem
./winmng --root /path/to/client-data --setpass 'mat-khau-may-khach'
./winmng --root /path/to/client-data --outbound-only --server https://relay.example.com:8766
```

Để dùng HTTP, chạy relay mặc định và dùng URL `http://...` ở `--server`.
Nếu đặt `relay.token` hoặc `WINMNG_RELAY_TOKEN`, hai máy dùng cùng token đăng
ký. Token này độc lập với mật khẩu đăng nhập manager.
Với CA riêng, đặt `WINMNG_RELAY_CA_CERT=/path/to/ca.pem` trên máy khách để
tin CA của relay; vẫn kiểm tra hostname và chuỗi certificate. Nếu không đặt,
máy khách dùng bộ CA công khai mặc định. Trình duyệt cũng cần tin CA tương ứng.

Hai đầu Rust truyền HTTP theo từng chunk có giới hạn bộ đệm. Giao thức relay
cũ vẫn được hỗ trợ với giới hạn 16 MiB mỗi request/response, tối đa hai request
đồng thời. Cookie đăng nhập được chuyển qua cả HTTP lẫn WebSocket và giới hạn
theo từng client. WebSocket có xác thực cần dùng relay Rust mới ở cả hai đầu.
Chuyển tiếp hỗ trợ địa chỉ bind IPv4, IPv6 và LAN cụ thể.
Hai đầu mới tự thương lượng truyền frame WebSocket nhị phân trực tiếp để
giảm encode/base64; vẫn nhận giao thức cũ. Desktop gửi input theo thứ tự trên
WebSocket và xác nhận từng lệnh, HTTP vẫn được hỗ trợ. Xác nhận frame giúp
stream không tích lũy ảnh cũ khi đường truyền chậm; clipboard ngừng hỏi khi
không được hỗ trợ, tab ẩn hoặc không có quyền trình duyệt.

## Bộ nhớ và hiệu năng

- Axum/Tokio, 2–4 worker và tối đa 32 blocking worker; không tạo thread HTTP
  cho từng kết nối. Các tính năng thư viện không cần thiết được tắt.
- File upload/download được stream qua đĩa, hỗ trợ HTTP Range; ZIP/TAR/gzip
  dùng bộ đệm giới hạn. Định dạng khác dùng `7z` nếu máy đã cài.
- Terminal lưu tối đa 80 KB lịch sử mỗi phiên; log module cũng có giới hạn.
  Số phiên, tác vụ và hàng đợi đều được giới hạn.
- Metrics dùng chung snapshot có cache 800 ms; API tiến trình cache 2 giây.
- Linux hiển thị đường dẫn `/...` thật; không thêm ổ giả `C:`. Lưu file giữ
  quyền executable; tên file Unicode, dấu nháy và backslash được giữ đúng.
- Terminal mobile giữ ngữ cảnh ghép dấu Telex/VNI, tránh gửi lặp Enter và
  Backspace. Thanh phím nổi hai hàng bám theo viewport và bàn phím ảo; phím
  modifier có trạng thái chốt, phím điều hướng hỗ trợ nhấn giữ. Chế độ giữ
  màn hình dừng tự cuộn để đọc log cũ trong khi PTY tiếp tục chạy. Paste và
  dữ liệu PTY giữ đúng ranh giới UTF-8.
- Release dùng `opt-level=3`, ThinLTO, một codegen unit và strip symbols;
  ThinLTO giảm chi phí build trên thiết bị ít RAM.

Mức RAM và tốc độ thực tế phụ thuộc workload, số phiên terminal, kích thước
màn hình và hệ điều hành; cấu hình này ưu tiên tốc độ và hạn chế cấp phát.

## Nền tảng

Quản lý file, module và terminal hỗ trợ Windows/Unix. Desktop capture, input,
clipboard, microphone PCM và agent theo Windows logon session dùng trực tiếp
Win32; các API này trả lỗi rõ ràng trên hệ điều hành khác. Desktop stream dùng
JPEG hoặc Raw cho vùng ảnh thay đổi, hoặc codec video nếu máy và trình duyệt
hỗ trợ; không thêm thư viện xử lý ảnh lớn vào binary.

Windows session agent yêu cầu quyền lấy token của session tương ứng; việc
chạy từ desktop hiện tại vẫn hoạt động khi không có quyền này. Âm thanh là
microphone giống bản cũ. Trên Android/Termux, hệ thống có thể chặn `/proc` và
thông tin của tiến trình khác; metrics trả trạng thái không khả dụng khi bị chặn.

App Modules dùng manifest JSON định nghĩa trường nhập liệu, toggle, giao diện
HTML nhúng, nút hành động, tham số tiến trình và file phụ. Hành động có thể
tải executable phù hợp theo hệ điều hành/kiến trúc vào thư mục module rồi chạy
với tham số do manifest chỉ định. Không có module mẫu hay nút start/stop chung;
giao diện hành động do từng manifest quyết định.

Trong **App Modules**, tab **Install package** nhận manifest `.json` hoặc
gói `.zip` tối đa 128 MiB. ZIP chứa `manifest.json` ở gốc hoặc trong một thư
mục bao ngoài, cùng HTML/file phụ/binary. Manifest chỉ có HTML hoặc hành động
không cần `entry`; nếu khai báo `entry` thì file đó phải tồn tại trong gói.
Mở module để dùng các tab **Overview**, **Files**, **Output**, **Update ZIP**.
Danh sách module có tìm kiếm và lọc trạng thái; trang Files có phân trang.

Để cập nhật, chọn ZIP trong **Update ZIP** của module có cùng ID. Bản cập
nhật thay file có trong gói, giữ nguyên `module_config.json`, file hiện có
trong `data/` và các file cũ không có trong gói mới. Nên đặt dữ liệu lâu dài
trong `data/`. Module đang chạy cần được dừng bằng hành động do manifest
cung cấp trước khi cập nhật; hệ thống không tự dừng tiến trình. Gói lỗi
không thay đổi module đang cài; thao tác đang bận trả lỗi ngay để thử lại.
Module có symlink/file đặc biệt được từ chối cập nhật và giữ nguyên dữ liệu.

Lỗi khởi động và lỗi nghiêm trọng được in ra terminal và ghi vào
`~/.winmng/winmng.log`; log cũ được xoá khi khởi động.

## Giao diện và Settings

Thanh tab bên trên cho phép chuyển nhanh giữa các mục và đánh dấu mục đang
mở. Các thư viện biểu đồ, icon, terminal và trình soạn thảo được nhúng cùng
binary; giao diện chính không cần truy cập CDN. File Manager giới hạn 200
hàng mỗi trang, giữ lựa chọn giữa các trang; upload tối đa ba file đồng thời.

Danh sách ổ chỉ hiển thị mount là thư mục mà server đọc và truy cập được;
bind mount dạng file của Docker được ẩn. Lỗi mở thư mục, đọc hoặc tải file
hiện trong dialog của File Manager, giữ nguyên trang hiện tại. FIFO, socket
và thiết bị đặc biệt được từ chối; tải file thường vẫn theo luồng và hỗ trợ
tiếp tục bằng byte range.

Giao diện mặc định dùng tiếng Anh. Mở **Settings** trong menu chính hoặc biểu
tượng bánh răng để chọn English/Tiếng Việt, giao diện sáng/tối và cỡ chữ
terminal (8–32 px). Tùy chọn được lưu riêng trong trình duyệt, áp dụng ngay và đồng bộ
giữa các tab cùng trình duyệt; không sửa `config.json` của server.

Terminal tự điều chỉnh vùng hiển thị và kích thước PTY theo `visualViewport`
khi bàn phím mobile mở, xoay màn hình hoặc zoom. Phím phụ và khoảng trống trên
thanh phím giữ nguyên trạng thái bàn phím; nút Keyboard dùng để mở/ẩn bàn phím.
Ứng dụng như `htop` nhận đúng phím trong chế độ application cursor và sự kiện
chạm/scroll khi ứng dụng bật mouse tracking; ứng dụng chỉ dùng bàn phím trong
alternate screen có thể nhận Up/Down khi vuốt. Không ép gửi chuột tới chương
trình không yêu cầu giao thức chuột.

Task Manager cập nhật theo mẫu metrics thay vì dựng lại giao diện mỗi frame;
giữ lại ô CPU và hiển thị tối đa 128 core mỗi trang trên máy có nhiều core.
Phần CPU hiển thị thời gian hoạt động từ lúc máy khởi động theo ngày:giờ:phút:giây.
Quét process dùng bộ lấy mẫu riêng để không chặn CPU metrics. Kết nối metrics
có timeout, fallback và tự kết nối lại.

Danh sách process chỉ tải đoạn đang hiển thị cùng một đoạn đệm phía trên và
một đoạn phía dưới, mỗi đoạn có số dòng theo chiều cao bảng. Hai đoạn đệm chỉ
lưu trong bộ nhớ client, không dựng thành dòng DOM. Cuộn tới vùng mới sẽ dùng
đệm hoặc tải cửa sổ mới; client không giữ toàn bộ danh sách. Tìm kiếm, lọc và
sắp xếp chạy trên toàn snapshot ở server trước khi lấy đoạn cần gửi.

`GET /api/processes` nhận `offset`, `limit` (1–128, mặc định 20), `q`
(tối đa 256 byte UTF-8), `filter=all|system|user`,
`sort=cpu|mem|pid|name|user|status` và `order=asc|desc`. Response giữ
`status`, `processes`, `restricted`, `sampled_at` và thêm `total`,
`total_all`, `offset`, `limit`, `window_start`. `processes` chỉ gồm tối đa
ba đoạn, từ `max(0, offset-limit)` tới `min(total, offset+2*limit)`; hai
đầu danh sách có thể thiếu đoạn đệm. Gọi không có query cũng trả cửa sổ
giới hạn, không trả toàn bộ process. Snapshot hệ điều hành vẫn dùng chung
cache 2 giây trong backend; cơ chế này giảm dữ liệu truyền và RAM client.

## Binary từ CI

Workflow [build.yml](.github/workflows/build.yml) build release cho bốn target:

| Hệ điều hành | Kiến trúc | Rust target |
| --- | --- | --- |
| Linux | x64 | `x86_64-unknown-linux-musl` |
| Linux | ARM64 | `aarch64-unknown-linux-musl` |
| Windows | x64 | `x86_64-pc-windows-msvc` |
| Windows | ARM64 | `aarch64-pc-windows-msvc` |

Mỗi artifact chỉ chứa `winmng` hoặc `winmng.exe` của target tương ứng, không
kèm source, HTML, mật khẩu, cấu hình hay cache build.

Linux dùng target musl để giảm phụ thuộc thư viện động trên máy đích;
Windows MSVC bật CRT tĩnh (`+crt-static`). Chọn đúng hệ điều hành và kiến trúc.
Binary Linux musl không thay thế bản build Android/Termux.

CI cache các dependency Cargo và output biên dịch theo target để rút ngắn
lần build tiếp theo. Cache phục vụ build; artifact tải về chỉ có binary.

## Kiểm tra và dọn build

```sh
cargo fmt --all -- --check
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
node --test tests/*.test.cjs
# Kiểm tra bỏ từng thư mục chức năng bằng bản sao source/dữ liệu tạm:
node tests/source_features_smoke.cjs
# Kiểm tra giao diện login/lỗi từ template bằng Chromium:
CHROMIUM=google-chrome node tests/public_ui_browser_smoke.cjs
# Kiểm tra trình duyệt thật nếu có Chromium và binary đã build:
node tests/browser_smoke.cjs ./target/release/winmng
# Kiểm tra binary độc lập, thư mục home mới và dữ liệu giữ qua restart:
node tests/standalone_smoke.cjs ./target/release/winmng
# HTTPS và tunnel hai máy bằng dữ liệu tạm (HTTPS smoke cần openssl):
node tests/https_smoke.cjs ./target/release/winmng
node tests/relay_smoke.cjs ./target/release/winmng
RELAY_SMOKE_TLS_RELAY=1 node tests/relay_smoke.cjs ./target/release/winmng
# Linux: Xvfb/ffmpeg/xmessage, cc và Xlib headers cho fixture kiểm chứng:
node tests/native_remote_smoke.cjs ./target/release/winmng
NATIVE_REMOTE_RELAY=1 node tests/native_remote_smoke.cjs ./target/release/winmng
CHROMIUM=google-chrome node tests/relay_browser_smoke.cjs ./target/release/winmng
cargo clean
```

Khi triển khai lần đầu, chỉ cần binary phù hợp; server tự tạo thư mục dữ liệu.
Khi chuyển máy hoặc cập nhật binary, giữ hoặc chuyển cả thư
mục dữ liệu để tiếp tục dùng mật khẩu, module và trạng thái cũ. Không đóng gói
dữ liệu cá nhân vào artifact CI.

`target/` là cache build có thể xoá bằng `cargo clean`. Chép binary muốn giữ
ra ngoài `target/` trước khi dọn. Cache/build, virtualenv và toàn bộ mã
Python/C++ của bản cũ đã được loại bỏ.

Yêu cầu mới nhất của chủ dự án cho phép cài công cụ Rust, kiểm tra, build và
chạy cục bộ. Khi smoke test, dùng home hoặc `--root` tạm để bảo toàn dữ liệu
thật. Linux x64 có thể build binary musl độc lập như sau:

```sh
rustup target add x86_64-unknown-linux-musl
CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc \
CC_x86_64_unknown_linux_musl=musl-gcc \
cargo build --release --locked --target x86_64-unknown-linux-musl
cp target/x86_64-unknown-linux-musl/release/winmng ./winmng
./winmng --help
```

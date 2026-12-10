# WinMNG — Rust

Backend được viết bằng Rust: quản lý file, tiến trình, terminal PTY/ConPTY,
module, điều khiển Windows và chuyển tiếp HTTP/WebSocket. Không cần Python,
virtualenv, Flask hoặc chương trình C++ phụ trợ. Giữ giao diện và tài nguyên
client gốc; sửa JavaScript cho đường dẫn Linux, bàn phím tiếng Việt và hiển thị
dữ liệu an toàn. HTML/CSS được nhúng vào binary khi build; MiniJinja render
trực tiếp các template đã nhúng.

## Build và chạy

Cần Rust stable hỗ trợ edition 2024 và C compiler cho thư viện TLS.

```sh
cargo build --release --locked
./target/release/winmng --setpass 'mat-khau-moi'
./target/release/winmng
```

Bản release đã chép ra thư mục project có thể chạy trực tiếp bằng
`./winmng`, kể cả sau khi dọn `target/`.

Windows dùng `target\release\winmng.exe`. Có thể chép riêng binary ra thư mục
bất kỳ rồi chạy; không cần chép HTML/CSS hoặc cài Cargo/Rust trên máy đích.
Các file HTML/CSS trong repository vẫn được giữ để chỉnh sửa và nhúng lại ở
lần build tiếp theo.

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
  "remote_desktop": {
    "backend": "auto",
    "default_xstartup": "xterm",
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

`remote_desktop` chọn backend capture (`auto`, `x11`, `wayland`, `gpu`,
`windows`); bàn phím, chuột và clipboard dùng cùng phiên/backend capture.
FPS, JPEG quality và scale được giới hạn khi đọc cấu hình. `allow_input`
mặc định là `false`. Chỉnh capture, input và chất lượng trong hộp bánh răng
ngay trong tab **Remote desktop**; trang **Settings** chung chỉ đặt lệnh
`default_xstartup`. Các tùy chọn này được lưu vào `config.json`.
`relay.token` là token đăng ký tùy chọn dùng chung giữa relay và agent;
không đưa token thật vào Git.

Trong hộp cài đặt của Remote desktop, chọn **X11** hoặc **Wayland**, nhập
lệnh startup và bấm **Create session** để tạo màn hình mới. X11 cần `Xvfb`
và `ffmpeg`; Wayland cần `sway` (backend headless wlroots) và `grim`.
Lệnh startup phải giữ ứng dụng/desktop chạy, ví dụ `exec xterm` cho X11
hoặc `exec foot` cho Wayland khi đã cài ứng dụng tương ứng. Phiên tạo thành
công xuất hiện trong danh sách màn hình. **Open log** mở hộp realtime giữ
90 dòng cuối, có **Copy all**; chỉ các phiên tạo ở đây mới có log này.
Nếu server màn hình, lệnh startup hoặc capture khởi động lỗi, tiến trình
của phiên mới được dừng và log lỗi vẫn còn để xem.
Khi manager chạy bằng root, desktop và startup chạy dưới người gọi `sudo`
nếu có; nếu không, chúng chạy dưới `nobody` với home tạm `/tmp`.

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
file/tiến trình/terminal tuân theo tài khoản chạy server.

## Chuyển tiếp

Một binary phục vụ cả manager và relay:

```sh
# Máy chủ public, mặc định port 8766 trong chế độ relay:
./target/release/winmng --relay
# Máy được quản lý:
./target/release/winmng --port 8081 --server https://relay.example.com
```

Mở `/` trên relay để xem danh sách; truy cập `/winmng/<id>/web/` để đăng nhập
vào máy tương ứng. `--reset-id` tạo ID mới rồi thoát. Trạng thái relay mặc định
là `<thư mục dữ liệu>/svtwinmng/svtwinmng_state.json`; `--state-file` hoặc
`SVTWINMNG_STATE` đổi đường dẫn. Dùng `--root /path/to/fmngweb` hoặc
`--state-file /path/to/old/svtwinmng_state.json` để tiếp tục đọc trạng thái cũ.

Hai đầu Rust truyền HTTP theo từng chunk có giới hạn bộ đệm. Giao thức relay
cũ vẫn được hỗ trợ với giới hạn 16 MiB mỗi request/response, tối đa hai request
đồng thời. Cookie đăng nhập được chuyển qua cả HTTP lẫn WebSocket và giới hạn
theo từng client. WebSocket có xác thực cần dùng relay Rust mới ở cả hai đầu.
Chuyển tiếp hỗ trợ địa chỉ bind IPv4, IPv6 và LAN cụ thể.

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
JPEG cho vùng ảnh thay đổi, không cần thư viện xử lý ảnh lớn.

Windows session agent yêu cầu quyền lấy token của session tương ứng; việc
chạy từ desktop hiện tại vẫn hoạt động khi không có quyền này. Âm thanh là
microphone giống bản cũ. Trên Android/Termux, hệ thống có thể chặn `/proc` và
thông tin của tiến trình khác; metrics trả trạng thái không khả dụng khi bị chặn.

App Modules dùng manifest JSON định nghĩa trường nhập liệu, toggle, giao diện
HTML nhúng, nút hành động, tham số tiến trình và file phụ. Hành động có thể
tải executable phù hợp theo hệ điều hành/kiến trúc vào thư mục module rồi chạy
với tham số do manifest chỉ định. Không có module mẫu hay nút start/stop chung;
giao diện hành động do từng manifest quyết định.

Lỗi khởi động và lỗi nghiêm trọng được in ra terminal và ghi vào
`~/.winmng/winmng.log`; log cũ được xoá khi khởi động.

## Giao diện và Settings

Giao diện mặc định dùng tiếng Anh. Mở **Settings** trong menu chính hoặc biểu
tượng bánh răng để chọn English/Tiếng Việt, giao diện sáng/tối, cỡ chữ terminal
(8–32 px), số dòng lịch sử (0–10.000), và điều khiển cảm ứng cho ứng dụng
terminal. Tùy chọn được lưu riêng trong trình duyệt, áp dụng ngay và đồng bộ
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
# Kiểm tra trình duyệt thật nếu có Chromium và binary đã build:
node tests/browser_smoke.cjs ./target/release/winmng
# Kiểm tra binary độc lập, thư mục home mới và dữ liệu giữ qua restart:
node tests/standalone_smoke.cjs ./target/release/winmng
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

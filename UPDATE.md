# Nhật ký cập nhật

Tài liệu này ghi lại yêu cầu của chủ dự án và các thay đổi đã làm để agent tiếp theo có thể tiếp tục mà không phải suy đoán. Chi tiết quy tắc làm việc nằm trong `AGENTS.md`; lệnh chạy nằm trong `README.md`.

## Yêu cầu xuyên suốt

- Viết lại backend hoàn toàn bằng Rust, ưu tiên tốc độ và mức dùng RAM thấp.
- Xoá toàn bộ file Python cũ và build/cache không còn dùng.
- Giữ nguyên client HTML/CSS và dữ liệu; chỉ sửa client để fix lỗi hoặc tương thích, không xoá file client.
- Tự xử lý và kiểm tra nhiều lượt các lỗi đường dẫn Linux, terminal tiếng Việt trên mobile và lỗi phát hiện thêm. Chủ dự án yêu cầu phối hợp 6 agent.
- Giữ `pass.hash`, ID client, trạng thái relay, cấu hình module và dữ liệu người dùng.

## Sửa GUI module trả 404 trong CI — 2026-12-09

- CI Linux ARM64 đã chạy binary và báo standalone smoke thất bại tại
  `/api/modules/gui_fragment?id=smoke_module` (404 thay vì 200).
- `src/modules.rs`: nhận HTML trực tiếp từ `manifest.html`, `gui.html` hoặc
  `gui.file` mà không yêu cầu khai báo thêm `gui.kind/type`. Giữ hỗ trợ
  manifest cũ và giới hạn kích thước/đường dẫn file. Cả route fragment và
  iframe dùng chung phần xử lý đã sửa.
- Thêm regression cho các nguồn HTML và manifest cũ; standalone smoke vẫn
  dùng HTML trực tiếp và kiểm tra thêm route iframe thực tế của client.
- Kết quả Actions của commit trước cũng báo lỗi định dạng Rust. Đã chạy
  formatter để ghi lại định dạng; cập nhật regression escape ID module theo
  vị trí JSON trong JavaScript của client hiện tại và mock DOM tối thiểu cho
  test bàn phím sau khi client thêm thanh điều khiển mobile.
- Actions của commit `a397dc7` đã build và chạy standalone smoke thành công
  trên Linux x64/ARM64 và Windows x64/ARM64. Job checks qua định dạng nhưng
  Clippy báo borrow thừa khi ghi log HTTP; đã bỏ borrow để chạy lại CI.
- Không chạy compile/test/check cục bộ theo yêu cầu. Actions run
  `48315730171` của commit `a1a1dac` đã thành công: fmt, Clippy, Rust tests,
  client tests và build/standalone smoke trên cả bốn target Linux/Windows
  x64/ARM64. Kết quả này xác minh smoke nhúng HTML/iframe; không xác nhận
  đã thử thao tác bàn phím Android thực tế hoặc toàn bộ chức năng Windows.

## Terminal mobile, module JSON và vận hành — 2026-12-09

- Yêu cầu mới ghi đè quy trình kiểm tra trước đây: không compile, test hoặc
  check cục bộ vì thiết bị ít RAM; commit/push để GitHub Actions build. Các
  kết quả ở những mục lịch sử bên dưới không xác nhận cho đợt thay đổi này.
- Terminal mobile giữ viewport khi gõ và dùng thanh phím nổi hai hàng theo
  màn hình/zoom, nằm trên bàn phím Android. Phím Ctrl/Alt và giữ màn hình
  dùng trạng thái chốt màu; phím điều hướng nhấn giữ phát lặp, giữ màn hình
  không dừng tiến trình hoặc nhận log.
- PTY mặc định bắt đầu ở home (`~`) và có thể đổi bằng `terminal_home`
  trong file cấu hình chính.
- App Modules chuyển sang manifest JSON định nghĩa input, toggle, HTML và
  hành động chạy binary. URL tải binary thay `$os`, `$arch`, `$exe` theo máy;
  file tải về nằm trong thư mục module. Không phân phối example/hướng dẫn
  module, không có nút start/stop/restart chung; nút do manifest quyết định.
- Manager mặc định cổng 8765, relay 8766. Lỗi mở cổng và lỗi nặng được in ra
  terminal và ghi vào `~/.winmng/winmng.log`; log cũ được dọn khi chạy lại.
- Tài liệu được cập nhật theo giao diện/config mới; chưa chạy kiểm tra cục bộ
  và không khẳng định runtime Android hoặc Windows đã được xác minh.
- Trước khi push, rà mã và sửa lỗi đọc response import hai lần trong smoke,
  lời gọi tác vụ module, nhập manifest JSON và ghi lỗi khởi động vào log.
  Đã xoá file ISO Windows tải thừa theo yêu cầu; không đưa vào Git.

## Đợt chuyển đổi Rust và sửa lỗi

- Thay backend cũ bằng binary Rust: xác thực, quản lý file, module, terminal PTY, metrics hệ thống, remote desktop/input và relay HTTP/WebSocket.
- Tắt các feature dependency không cần thiết, dùng Axum/Tokio; giới hạn buffer/tác vụ và stream file. Release dùng `opt-level=3`, ThinLTO, một codegen unit và strip symbols.
- Giữ template/client gốc. Không còn mã Python/C++ phụ trợ cũ trong project; module runtime được chuyển sang Rust.
- Linux/Termux dùng path bản địa; sửa thao tác file để giữ tên UTF-8, dấu nháy/backslash, quyền executable và không đưa tên file vào HTML không an toàn.
- Sửa terminal mobile để giữ composition/IME, tiếng Việt Telex/VNI, emoji và paste, tránh gửi phím Enter/Backspace hai lần.
- Sửa vòng đời module/log/process, cấp phát permit screenshot, cache metrics, kiểm soát session remote/agent, giới hạn relay và shutdown khi WebSocket còn mở.
- Bổ sung regression Node/Rust tests và `tests/browser_smoke.cjs` để thử đăng nhập, tên file Linux, module Rust, terminal mobile và shutdown trên Chromium.

## Kết quả lịch sử trước đợt nhúng tài nguyên — 2026-12-09

Các số liệu và kết quả trong mục này thuộc bản trước khi nhúng toàn bộ client
và đổi thư mục dữ liệu mặc định. Chúng được giữ làm lịch sử; không thay thế
kết quả kiểm chứng bản nhúng và workflow đa nền tảng bên dưới.

- Thư mục làm việc: `/data/data/com.termux/files/home/fmngweb` (Termux, aarch64). Rust/Cargo edition 2024.
- Cấu hình release dùng `opt-level=3`, ThinLTO, một codegen unit, panic abort và strip symbols. Lệnh `cargo build --release --locked` đã hoàn tất thành công; binary release mới 6.402.920 byte (khoảng 6,1 MiB).
- `cargo fmt --all -- --check` đạt; `cargo clippy --all-targets --locked -- -D warnings` đạt; `cargo test --locked` đạt **58/58**; `node --test tests/*.test.cjs` đạt **30/30**.
- `node tests/browser_smoke.cjs ./target/release/winmng` với Chromium thật đạt: login, path Linux và tên file Unicode/dấu nháy/backslash, module Rust tích hợp, terminal mobile IME tiếng Việt/emoji và shutdown khi WebSocket còn mở.
- `./target/release/winmng --help` đạt. Binary mới được chép thành `./winmng` để chạy độc lập sau khi dọn cache; sau đó `cargo clean` xoá `target/`.
- Sau cleanup, `./winmng --help` và `node tests/browser_smoke.cjs ./winmng` đều đạt lại. Smoke chờ drive list tải xong trước khi điều hướng để tránh race trong harness; lệnh thử `printf` dùng `String.raw` để giữ nguyên escape newline.
- Đã dọn 5.557 file build/cache (khoảng 1,2 GiB) bằng `cargo clean`; giữ binary mới ở `./winmng`. Không còn `.py`, `target/` hoặc thư mục build/cache cũ trong project. Toàn bộ 10 đường dẫn client gốc và dữ liệu người dùng vẫn được giữ.
- Windows native branch đã được kiểm tra kiểu dữ liệu qua metadata harness; chưa xác minh runtime trực tiếp trên Windows. Không ghi là đã test Windows thực tế.
- Đã thêm `AGENTS.md` theo yêu cầu: quy tắc Rust, bảo toàn client/dữ liệu, path Linux, IME mobile, quy trình đa agent, build/test/dọn cache và yêu cầu ghi nhật ký thay đổi vào `UPDATE.md`.

## Nhúng client, tách dữ liệu và chuẩn bị CI đa nền tảng — 2026-12-09

- `src/assets.rs` nhúng tám template HTML và `static/style.css`; server render
  và phục vụ trực tiếp từ binary. File client nguồn vẫn được giữ trong project
  để chỉnh sửa và nhúng lại khi build.
- `src/main.rs` mặc định dùng `~/.winmng` làm thư mục dữ liệu, Windows dùng
  `%USERPROFILE%\.winmng`. `--root PATH` đổi thư mục dữ liệu, không còn chỉ định
  vị trí HTML/CSS. Để tiếp tục dùng dữ liệu project cũ, chạy các lệnh với
  `--root /path/to/fmngweb` hoặc chuyển dữ liệu sang thư mục mặc định mới.
- `src/config.rs` tự tạo `config.json` khi chưa có, mặc định `host` là
  `0.0.0.0`, `port` là 80, `relay_port` là 8080 và `server` là null. File đã có
  được đọc trong giới hạn 64 KiB và không bị ghi đè. Host/port ưu tiên CLI,
  biến môi trường rồi JSON; `--server` ưu tiên hơn trường JSON.
- `src/modules.rs` đã từng nhúng manifest/config/source/GUI mẫu của bản cũ. Mục
  này là lịch sử trước yêu cầu JSON mới; bản hiện tại không tự tạo module mẫu.
- `.github/workflows/build.yml` cấu hình bốn target Linux x64/ARM64 dùng
  musl và Windows x64/ARM64 MSVC dùng CRT tĩnh (`+crt-static`), cache
  Cargo/output theo target. Workflow kiểm tra ELF/CRT và chạy standalone smoke.
  Artifact chỉ chứa binary tương ứng, không chứa source, HTML, cấu hình cá
  nhân, mật khẩu hoặc cache. Chưa ghi nhận kết quả chạy workflow từ GitHub tại
  thời điểm bổ sung mục này.
- `README.md`, `AGENTS.md` ghi cách chạy độc lập, vị trí dữ liệu, chuyển dữ
  liệu cũ và kiểm tra cần thiết. `.gitignore` loại binary ở gốc, output CI và
  dữ liệu bí mật; giữ client nguồn và module do người dùng cài.
- Cần ghi kết quả build/test mới của bản nhúng sau khi thực hiện; các số liệu
  kích thước binary, 58 test Rust và 30 test Node ở mục trên là lịch sử của bản
  trước, không phải xác nhận cho thay đổi mới này.

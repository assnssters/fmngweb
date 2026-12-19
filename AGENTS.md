# Hướng dẫn cho agent làm việc trong dự án

## Yêu cầu của chủ dự án

- Viết lại backend hoàn toàn bằng Rust; ưu tiên thư viện gọn, ít dùng RAM và chạy nhanh.
- Xoá mã nguồn Python cũ (`.py`) cùng mã/build/cache cũ không còn dùng. Không phục hồi các bản Python/C++ cũ.
- Giữ nguyên các file client hiện có, bao gồm HTML, CSS, hình ảnh, module GUI và dữ liệu người dùng. Chỉ sửa client khi cần sửa lỗi hoặc để tương thích backend Rust; không xoá hay thay thế giao diện.
- Giữ mật khẩu/hash, ID client, trạng thái relay, cấu hình module và dữ liệu người dùng. Dùng dữ liệu tạm khi thử nghiệm.
- Binary phân phối phải chạy độc lập: nhúng toàn bộ template chính và CSS qua `src/assets.rs`. Giữ file client nguồn trong repository để tiếp tục bảo trì; không yêu cầu các file đó nằm cạnh binary lúc chạy. Không nhúng hoặc tự tạo module ví dụ.
- Dữ liệu mặc định ở `~/.winmng` (`%USERPROFILE%\.winmng` trên Windows); `--root` chỉ đổi thư mục dữ liệu. Các lệnh đổi mật khẩu, reset ID và chạy server phải dùng cùng thư mục dữ liệu nếu cần chia sẻ cấu hình. Khi thử bản nhúng, dùng home hoặc `--root` tạm để không thay đổi dữ liệu thật.
- `config.json` được tạo với giá trị mặc định khi chưa có và đọc lại khi khởi động, giới hạn 64 KiB. Không ghi đè cấu hình người dùng. Host/port ưu tiên cờ CLI, rồi biến `HOST`/`PORT`, rồi JSON; `--server` ưu tiên hơn JSON. Không đưa cấu hình thực hoặc thông tin relay riêng vào Git/artifact.
- CI tạo binary cho bốn target Linux/Windows của workflow, Linux dùng musl và Windows MSVC bật `+crt-static`. Cache Cargo theo target; artifact chỉ chứa binary, không chứa source, HTML, dữ liệu riêng hay cache. Không khẳng định đã test runtime của target nếu mới cross-build hoặc kiểm tra kiểu.
- Người dùng đã yêu cầu tự chủ động xử lý lỗi, kiểm tra lại nhiều lượt và phối hợp nhiều agent. Hãy hoàn thành công việc trong phạm vi này, không dừng ở kế hoạch hay hỏi lại cho các thao tác build/test/dọn cache thông thường.

## Lỗi và hành vi cần giữ đúng

- Trên Linux/Termux dùng đường dẫn `/...` bản địa; không hiển thị hoặc lưu ổ giả kiểu `C:/...` hay `C:\...`.
- Hỗ trợ tên file UTF-8/tiếng Việt, dấu nháy và ký tự đặc biệt an toàn. Không nội suy dữ liệu người dùng vào HTML; dùng DOM API hoặc escape phù hợp.
- Terminal trên điện thoại phải giữ đúng IME/composition, dấu tiếng Việt Telex/VNI, emoji và paste; không gửi Enter/Backspace lặp hoặc làm hỏng nội dung đang ghép.
- Giữ client HTML/CSS và các route/giao thức cần tương thích. Các thay đổi giao thức phải được áp dụng đồng bộ và có lý do rõ ràng.
- Giới hạn bộ đệm, số kết nối/tác vụ và kích thước dữ liệu từ client; giải phóng process, task và permit khi phiên kết thúc.
- Build release dùng profile gọn hiện có trong `Cargo.toml` (ThinLTO, strip symbols). Không thêm dependency hoặc runtime nặng nếu thư viện hiện có đáp ứng được.

## Ghi đè mới nhất của chủ dự án

- Terminal mobile phải giữ vùng nội dung ổn định khi bàn phím Android mở, không
  đẩy log lên ngoài viewport. Thanh điều khiển nổi phải bám toàn bộ chiều ngang
  viewport phía trên bàn phím, cập nhật khi xoay/phóng to và không làm ẩn bàn
  phím. Có hai hàng phím Esc/Key/giữ màn hình/Home/Up/End/PgUp và
  Tab/Ctrl/Alt/Left/Down/Right/PgDn; Ctrl, Alt và giữ màn hình có màu trạng
  thái, phím điều hướng hỗ trợ nhấn giữ.
- PTY bắt đầu tại `terminal_home` trong `config.json`, mặc định `~`.
- Module là manifest JSON tự mô tả: HTML nhúng hoặc file phụ, input/toggle,
  nút hành động, args và tải binary theo `$os`, `$arch`, `$exe`. Không thêm
  example/module hướng dẫn vào bản phát hành và không dựng nút start/stop chung;
  từng manifest tự quyết định hành động.
- Cổng mặc định manager là 8765, relay là 8766 và vẫn cho phép cấu hình/CLI
  ghi đè. Xoá `~/.winmng/winmng.log` khi khởi động; lỗi bind cổng và lỗi nặng
  phải vừa ghi log vừa in thẳng terminal.
- Yêu cầu mới nhất (2026-12-09): cài công cụ Rust, build và chạy cục bộ sau
  khi sửa. Yêu cầu này thay thế hạn chế không compile/test cục bộ trước đây;
  dùng dữ liệu tạm khi kiểm tra và không đổi dữ liệu thật.
- Yêu cầu mới nhất (2026-12-19): trong quá trình phát triển app, tự kiểm tra,
  build debug (`cargo build --locked`) và chạy ngay binary `target/debug/winmng`
  với dữ liệu tạm; không cần build release. Chỉ build/chạy release khi người dùng
  yêu cầu tạo bản phân phối hoặc chạy ngoài môi trường thật. Nếu server của lượt
  làm việc đang chạy bản cũ, khởi động lại bằng binary mới và cùng thư mục dữ
  liệu tạm; xác nhận HTTP hoạt động rồi báo URL. Chỉ coi công việc hoàn tất khi
  bản mới đã chạy thành công, không chỉ build.

## Quy trình làm việc

1. Đọc `UPDATE.md` và phần liên quan trong mã trước khi sửa; kiểm tra thay đổi chưa commit và tránh ghi đè việc của agent khác.
2. Chia việc theo vùng file tách biệt khi có nhiều agent. Trước build cuối, hợp nhất thay đổi và kiểm tra chúng cùng hoạt động.
3. Thông thường các lệnh kiểm tra Rust/client bên dưới được dùng trên máy build.
   Yêu cầu mới nhất cho phép compile/test/check cục bộ và yêu cầu build, chạy
   bản đã sửa. Chỉ báo các kiểm tra đã thực sự hoàn tất; phân biệt kết quả
   cục bộ với CI. Sửa HTML/CSS phải build lại binary mới áp dụng.
4. Cập nhật `UPDATE.md` khi hoàn tất thay đổi có ý nghĩa: tính năng/lỗi, file/vùng liên quan, kiểm chứng và giới hạn còn lại. Không ghi thông tin bí mật hoặc giá trị token/mật khẩu.
5. Trong phát triển, kiểm tra/chạy `target/debug/winmng`; chỉ khi được yêu cầu bản phân phối hoặc chạy ngoài thật mới build release. Trước khi dọn `target/`, phải tạo và kiểm tra binary cần dùng. Nếu yêu cầu giữ binary gọn ở thư mục dự án, chép đúng binary debug/release được yêu cầu ra `./winmng` rồi mới chạy `cargo clean`.
6. Chỉ dọn output/cache được sinh ra (`target/`, cache, build cũ). Không xoá HTML/client, `static/`, `modules/`, file dữ liệu, cấu hình người dùng hoặc file cần cho lúc chạy.
7. Giữ `/winmng`, `/winmng.exe`, hash mật khẩu, ID client và trạng thái relay ngoài Git/artifact. Không xoá dữ liệu module do người dùng cài đặt khi loại bỏ example khỏi mã nguồn.

## Lệnh thường dùng

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
node --test tests/*.test.cjs
cargo build --locked
node tests/browser_smoke.cjs ./target/debug/winmng
node tests/standalone_smoke.cjs ./target/debug/winmng
```

Chỉ khi được yêu cầu tạo bản phân phối hoặc chạy ngoài môi trường thật:

```sh
cargo build --release --locked
node tests/browser_smoke.cjs ./target/release/winmng
node tests/standalone_smoke.cjs ./target/release/winmng
```

README.md ghi cách chạy và cấu hình. `UPDATE.md` là nhật ký tiến độ theo đợt; bổ sung mục mới thay vì xoá lịch sử hữu ích.

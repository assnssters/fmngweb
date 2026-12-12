# Trạng thái reviewer — 2026-12-13

DONE: tạo lại README.md gọn vừa

Phạm vi duy nhất: review tác vụ trên dòng đầu UTODO, không làm tác vụ sau.
Đã gỡ đúng dòng README khỏi `UTODO.md`; giữ nguyên phần còn lại.

Kết quả:
- Worker rút README từ 492 xuống 219 dòng (`8e4617b`, `d9a4eab`).
- Reviewer đọc diff, source và phối hợp hai agent rà soát độc lập. Sửa thiếu
  FFmpeg `x11grab`/`kmsgrab` cho capture Linux và ghi Node.js 22+ cho bộ test.
  README cuối 222 dòng; không sửa backend/client.
- Commit sửa tài liệu `dc1f40a`; checkpoint review/queue `f07132f`.
- Nhật ký đầy đủ trong mục review mới của `UPDATE.md`.

Reviewer tự kiểm chứng tại gốc repository, tất cả lệnh sau đạt:
```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
node --test tests/*.test.cjs
cargo build --release --locked
node tests/standalone_smoke.cjs ./target/release/winmng
node tests/https_smoke.cjs ./target/release/winmng
node tests/relay_smoke.cjs ./target/release/winmng
git diff --check
```
135 test Rust, 159 test Node; các smoke dùng dữ liệu tạm.

Bản release đang chạy:
- Linux x64 GNU, `./winmng` ngoài Git; process khớp release.
- URL `http://127.0.0.1:8767`, PID 1951513.
- Root tạm `/tmp/fmngweb-build-preview-g6Py8I/data` được giữ qua restart.
- Login/CSS/Settings JS HTTP 200; hash dữ liệu tạm giữ nguyên (trừ log).
- Biên bản kiểm tra tạm `/tmp/fmngweb-readme-review-YBu5un/preview.json`.

Giới hạn:
- Chromium smoke hai lần timeout `Page.navigate` trước login. Probe riêng
  cũng treo trên HTTP server localhost tối giản, trước khi gửi request; trang
  `data:` mở được. Chưa xác minh smoke trình duyệt trong môi trường này.
  Không đổi code để né lỗi Chromium.
- Không chạy runtime Windows/ARM64/Termux hoặc CI đa target trong lượt này.
- Không đổi dữ liệu thật. Phần sửa UPDATE đã có trước lượt reviewer và các
  file `.run`, `BLOCKED.md`, `TODO.md`, `z` giữ nguyên ngoài commit.

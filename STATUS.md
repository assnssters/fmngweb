# Trạng thái worker — 2026-12-13

Tác vụ duy nhất: dòng đầu `UTODO.md`, “tạo lại README.md gọn vừa”.

Đã làm:
- Viết lại README từ 492 còn 219 dòng; giữ chạy nhanh, mật khẩu/root,
  cấu hình, HTTPS/relay, chức năng, build bốn target và lệnh kiểm tra.
- Đối chiếu source và nhờ agent review độc lập; sửa mô tả ưu tiên token,
  reset ID, log và nơi lưu cấu hình Remote.
- Commit README: `8e4617b`. Bổ sung nhật ký vào `UPDATE.md`.
- Build/chạy release Linux x64 GNU. Preview: `http://127.0.0.1:8767`,
  PID 1838291, root tạm `/tmp/fmngweb-build-preview-g6Py8I/data`.
- Login/CSS/Settings JS HTTP 200; binary process khớp release; giữ nguyên
  các file dữ liệu tạm cũ trừ log khởi động. Không đổi dữ liệu thật.

Kiểm chứng đã đạt (lệnh chạy tại gốc repository):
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
135 test Rust, 159 test Node; ba smoke dùng dữ liệu tạm.

Chưa làm / giới hạn:
- Tác vụ README đã hoàn tất; chờ reviewer xác minh và gỡ đúng dòng UTODO.
- Không sửa/xóa/sắp xếp `UTODO.md`, không làm tác vụ tiếp theo.
- Không chạy browser smoke hoặc runtime Windows/ARM64/Termux trong lượt này.
- Giữ phần thay đổi UPDATE có sẵn trước lượt làm việc ngoài commit của worker;
  các file `.run`, `BLOCKED.md`, `TODO.md`, `UTODO.md`, `z` có sẵn không đưa vào commit.

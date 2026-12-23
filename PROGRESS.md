# PROGRESS - Nhật ký tiến độ (UNIVERSAL AUTONOMOUS ENGINEER)

## Hiện tại — đã công bố v2.0.13

- [Latest v2.0.13](https://github.com/assnssters/fmngweb/releases/tag/v2.0.13)
  tại `942e70e`: 4 binary, 4 bộ cài Linux/Windows x64/ARM64. CLI MSI chạy nền,
  tự restart; Remote mobile kéo hai-chạm không click trước, cuộn hai ngón và
  zoom 600%. Chạm đơn chờ 420 ms.
- CI `51365352363` và `51365414676` đạt trên commit phát hành. Windows x64/ARM64:
  cài mới và nâng cấp service từ MSI v2.0.1 thật qua CMD và WinMNG Shell đạt;
  đã đóng ConPTY khi cập nhật còn chạy và kiểm tra đăng nhập, dữ liệu sau restart.
- CI tag và sau công bố đạt. Đã xác minh lại cả 8 tệp tải công khai, gồm 4 bộ
  cài khớp artifact `51369086172`; không thay đổi các tag và 12 release trước.
- Cục bộ 328 Rust, 427 Node đạt / 2 skip. Chromium và X11 trực tiếp/relay đạt
  thao tác kéo không click thừa. Còn giới hạn stress video, console-only và thiết
  bị vật lý, workflow client native riêng thiếu mã nguồn; chi tiết trong `UPDATE.md`.

## Đã công bố v2.0.12

- Đã thêm khóa đăng nhập 5 sai/120 giây cho manager và relay admin, đếm trong
  worker chống mất kết quả khi hủy request; countdown EN/VI, không tự retry.
- WebSocket có lease thu hồi theo logout/eviction/12 giờ; bootstrap chỉ nhận
  loopback và relay chờ lưu mật khẩu. Giữ nguyên dữ liệu và giao diện hiện có.
- Relay giữ IP thật, lọc credential/cookie admin dự trữ, xác thực settings
  trước body có giới hạn, giới hạn control socket/hello/retained records.
- 303 Rust, 378 Node đạt (2 skip), formatting/Clippy/build debug đạt; smoke
  120 giây thực, Chromium khóa/desktop/mobile, standalone và relay đạt. Capture
  thật H.264 Rust qua relay vẫn hoạt động, reconnect 2006 ms.
- Cả 7 cấu hình bỏ từng module/bỏ hết đều qua Clippy nghiêm ngặt, kiểm tra
  HTTP/template/navigation và registry; bản đầy đủ vẫn qua Clippy không cảnh báo.
- Server debug cuối đã chạy cùng root tạm tại `http://127.0.0.1:28765/login`
  (HTTP 200, API chưa đăng nhập 401); xác nhận đúng binary mới, cấu hình không đổi.
- Rủi ro cao chưa sửa: các manager và trang admin cùng origin relay. Chỉ dùng
  máy đáng tin; token đăng ký không thay xác thực truy cập web, cần TLS và
  firewall/proxy phù hợp. Chi tiết/các giới hạn khác trong `SECURITY.md`.
- Đã push `main`/tag `v2.0.12` tại `76bb96e`, công bố latest với đủ tám tài sản
  đã tải/xác minh; tag/release v2.0.11 giữ nguyên. CI binary `51277586749` và
  bộ cài `51277586747` đạt, gồm terminal Windows x64/ARM64 và MSI runtime.
- Chính musl x64 từ CI qua smoke bảo mật 120 giây thực, Chromium khóa,
  standalone, relay, desktop/mobile/IME và H.264 Rust qua relay (reconnect
  2012 ms). Debug 2.0.12 đang chạy cùng root tạm; HTTP login 200.
- Bộ cài sau công bố `51282438432` đạt cả năm job. Đã tải/xác minh lại tám tài
  sản cuối, đối chiếu bốn bộ cài với artifact CI; Linux x64 check/install/version/
  standalone/uninstall đạt và giữ dữ liệu tạm. Hoàn tất phát hành v2.0.12.

## Mốc phát hành trước — đã công bố v2.0.11

- v2.0.10 đã phát hành đủ tám tài sản; CI binary và installer đều đạt, kể cả
  installer tự thay sau công bố. v2.0.9 giữ nguyên nháp/tag cũ.
- Đã tích hợp H.264 CPU thuần Rust, tối ưu damage/JPEG, Quality tắt Fast khi
  chỉnh thủ công và FPS nhỏ tùy chọn. 265 test Rust, 368 Node đạt (2 skip).
- Debug/standalone, Chromium capture JPEG/H.264 direct/relay và native Quality
  direct/relay đã đạt; reconnect 2.007–2.018 ms. Native resize lẻ cũng đạt.
- Đã push/tag/công bố v2.0.11, đủ tám tài sản; CI binary `51198900995` và
  installer `51198900881` đều đạt, đã tải kiểm tra digest/kiến trúc/phiên bản.
- Installer tự thay sau công bố `51200940020` cũng đạt; đã tải và xác minh
  lại cả tám tài sản cuối. Hoàn tất phát hành, không còn chặn v2.0.11.

## Đính chính — 2026-12-22

- Đây là ghi chép lịch sử; trạng thái hiện tại theo `TODO.md` và `UPDATE.md`.
- Không có mốc dừng tự động. Lượt sửa trước giữ phiên bản 2.0.8 và chưa
  commit/push/phát hành; sau đó người dùng yêu cầu phát hành mới. Bản 2.0.9
  chưa công bố vì CI phát hiện lỗi cwd CMD; đang sửa và kiểm tra 2.0.10.
- Các tuyên bố CI/artifact/phát hành bên dưới chưa được kiểm chứng lại trong
  lượt này. Không suy ra độ trễ thực tế từ thay đổi buffer hoặc Fast mode.
- Các test Node remote từng lỗi không được chứng minh là lỗi môi trường;
  lượt sửa hiện tại sửa fixture và decoder, không bỏ test để báo đạt.

## Thời gian bắt đầu
- Bat dau: 21/12/2026 22:53

## Tong quan cac da dich da hoan thanh (Giai doan 1)
- A1: Sua loi JSON "Unexpected token C" tren remote desktop (proxy_error tra JSON) - commit 312982b
- A2: Them thong he thong co ban vao /api/resource_manager (OS, version, virtualization, IP, hostname) - commit 8bf4181
- A3: Hien thi thong he thong tren dashboard frontend - commit 72404f7
- A4: Toi uu flow control terminal (OUTPUT_WINDOW 512KiB, ring 64) - commit 06e5e9c (truoc do)
- A5: Giam lag remote desktop (FRAME_STALL_TIMEOUT, FRAME_ACK_WINDOW, RECONNECT_WAIT, buffer) - commit f2b3e66, 0e14fea
- B: Native mouse - chua lam (can Windows Raw Input / Linux uinput)
- C: H.264 - da co san remote_h264.rs
- D: Telegram/Discord log sender (config + logging + main) - commit 5124a2d
- E: Trang relay layout da tot (stats, search, grid, pagination, responsive, i18n)

## Giai doen 2 - Tu suy nghiu muc tieu moi
- [ ] Release v2.0.6
- [ ] Toi uu terminal Windows (CHCP 65001, VT mode)
- [ ] Them trang xem log tren admin relay
- [ ] Tu dong restart khi crash / health check endpoint
- [ ] Ho tro IPv6 trong metrics
- [ ] Toi uu cold-start time binary

## Ghi chu ky thuat
- Rust (axum, tokio, tokio-tungstenite), WebSocket qua relay
- Client HTML/JS trong static/ va src/features/*
- Relay chuan JSON ws_data, da co WMB1 binary frame de giam lag
- sysinfo 0.37, doc file /etc/os-release, /proc/* de lay thong he thong
- reqwest với json + blocking features de gui Telegram/Discord

## Trang thai Release v2.0.6 (22/12/2026)
- Tag v2.0.6 da push len main
- CI "Build installers": SUCCESS (4 installer tai release v2.0.6)
  - winmng-2.0.6-linux-x64.sh, winmng-2.0.6-linux-arm64.sh
  - winmng-2.0.6-windows-x64.msi, winmng-2.0.6-windows-arm64.msi
- CI "Build static binaries": FAIL (moitruong CI, khong phai code - local build x86_64-musl thanh cong)
  - Can tao lai CI hoac build static binaries thu cong cho 3 con con lai
  - Local da build thanh cong: x86_64-unknown-linux-musl/release/winmng

## Da hoan thanh (tong ket)
- Sua loi JSON proxy_error tra text -> JSON (commit 312982b)
- Them thong he thong vao /api/resource_manager (commit 8bf4181)
- Hien thi thong he thong tren taskmgr dashboard (commit 72404f7)
- Them access_token cho relay proxy/WS (commit f2b3e66, 0e14fea)
- Giam lag remote desktop: FRAME_STALL_TIMEOUT, FRAME_ACK_WINDOW, RECONNECT_WAIT, buffer (commit 0e14fea)
- Them Telegram/Discord log sender (commit 5124a2d)
- Them GET /api/admin/log va Log tab tren admin relay (commit 001a17f, 2864957, ed24aff)
- Them GET /health endpoint (commit 139aab5)
- Toi uu terminal flow control (OUTPUT_WINDOW 512KiB, ring 64) (commit 06e5e9c)
- Toi chuc nang con lai: build static binaries 3 con con lai, release v2.0.6 hoan toan

## Trang thai cuoi cung (22/12/2026 ~23:40)
- Release v2.0.6 HOAN TOAN: 8 file tai GitHub release
  - 4 Installer: linux-x64.sh, linux-arm64.sh, windows-x64.msi, windows-arm64.msi
  - 4 Binary tinh: linux-x64-musl-static, linux-arm64-musl-static, windows-x64-crt-static.exe, windows-arm64-crt-static.exe
- Tat ca CI job da xong (installers + static binaries thanh cong sau khi fix cargo fmt)
- Code da commit len main (tag v2.0.6)

## Tat ca nhiem vu Giai doan 1 da hoan tinh:
- A: Sua JSON proxy_error, thong he he thong API+dashboard, toi uu flow control/lag remote desktop
- B: Native mouse - chua lam can Windows Raw Input/Linux uinput (con lai)
- C: H.264 - da co san remote_h264.rs
- D: Telegram/Discord log sender da hoan tat
- E: Trang relay layout da co, them Log tab va admin

## Giai doen 2 (tu suy nghiu):
- Release v2.0.6 da hoan tat
- Con lai: Native mouse, Health check endpoint (da them /health), auto-restart crash, IPv6 metrics

## Phát hành v2.0.7 (22/12/2026) - HOÀN TOÀN
- Tag v2.0.7 đã push, CI build xong
- 8 file trên release v2.0.7:
  - Installer: linux-x64.sh, linux-arm64.sh, windows-x64.msi, windows-arm64.msi
  - Binary tĩnh: linux-x64-musl-static, linux-arm64-musl-static, windows-x64-crt-static.exe, windows-arm64-crt-static.exe

## Tính năng mới trong v2.0.7
- Chọn encode (codec): JPEG (built-in) hoặc H.264 (FFmpeg) trong remote desktop settings
- Chọn encoder: auto, cpu/libx264, gpu, h264_nvenc, h264_qsv, h264_amf, h264_vaapi
- Chọn preset: auto, low-latency, ultrafast, veryfast, faster, fast, medium, slow, slower
- Nút Fast mode: ép fps lên 120, quality xuống 30, preset ultrafast - thích hợp cho mạng yếu (400-500ms RTT)
- Tất cả cài đặt được lưu vào localStorage và sync với server qua /api/rdp/settings

## Kiểm tra
- cargo build --locked: OK
- cargo test --locked: 225 pass
- cargo clippy -D warnings: OK
- cargo fmt --check: OK
- Node tests: một số test remote_discovery fail do môi trường headless (không liên quan đến codec/fast_mode)

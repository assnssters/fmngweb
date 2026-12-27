# Nhật ký cập nhật

## WinMNG v2.0.18 — 2026-12-27

- Đồng bộ `Cargo.toml`, `Cargo.lock` và ví dụ cài đặt trong `README.md` với
  [v2.0.18](https://github.com/assnssters/fmngweb/releases/tag/v2.0.18).
  Bản này gom các thay đổi Remote Desktop dưới đây. Phân phối binary và bộ
  cài cho Linux/Windows, mỗi hệ điều hành có x64 và ARM64.
- GitHub bỏ qua bộ lọc đường dẫn khi đẩy tag. Giới hạn sự kiện `push` của
  `native-client.yml` ở các nhánh có thay đổi mã hoặc script build client riêng
  để tag của máy chủ không build workspace `client/` đã bỏ từ `04c6af2`.
  Giữ nguyên kiểm tra pull request, chạy thủ công và hai workflow phân phối.

## Remote Desktop: gộp cài đặt vào Công cụ — 2026-12-27

- `src/features/monitor/monitor.html`, `remote_tools.html` và `static/remote-tools.js`:
  nút ba thanh trượt đầu thanh bên mở **Công cụ**. Bỏ bánh răng riêng của
  Remote, nút nổi trùng chức năng và hai hộp thoại cũ. **Chỉ xem** luôn ở đầu
  bảng. Chuyển các thiết lập vào **Luồng hình**, **Màn hình**, **Phím tắt**,
  **Chụp và ghi**, **Khay nhớ tạm** và hướng dẫn cảm ứng vào **Hiển thị**.
  Giữ **Phiên** và **Nguồn**; mục **Tệp** hiện khi có File Manager. Cập nhật
  [cách dùng trong README](README.md#remote-desktop-monitor).
- Bỏ bộ đếm FPS cũ. **Phiên → Hiện thống kê kết nối** và báo cáo dùng chung
  số liệu codec, FPS, tốc độ truyền và độ trễ. Gộp các lần vẽ trong cùng một
  lần làm mới màn hình khi tính FPS, vẫn xác nhận ngay từng lần vẽ thành công.
  Tận dụng bộ định thời một giây của kết nối, giữ tối đa 60 mẫu cho biểu đồ.
  Ẩn thống kê trước khung đầu, khi ngắt kết nối và khi ẩn thẻ.
- Chuyển lựa chọn `showFps: true` sang `winmng.remote.view.v1.hud` nếu chưa
  có lựa chọn mới. Giữ tuỳ chọn cũ nếu trình duyệt từ chối ghi. HUD chỉ lưu
  cục bộ. Bỏ bộ nhớ đệm quyền điều khiển và các hàm gọi API Remote trùng lặp
  trong `static/settings.js`. Chỉ bật điều khiển khi manager xác nhận.
- Sửa nhãn FPS, tỷ lệ, chất lượng khi đổi cấu hình, đổi ngôn ngữ hoặc khi
  danh sách màn hình chưa tải xong. Giữ phím Tab trong bảng, trả tiêu điểm
  khi đóng và bỏ qua Escape khi người dùng đang gõ bằng IME.
- Kiểm tra cục bộ: `cargo build --locked`, định dạng, Clippy với `-D warnings`,
  binary độc lập, **350** kiểm thử Rust và **465** kiểm thử Node đạt; bỏ qua
  **2** kiểm thử công cụ build Windows. Chromium kiểm tra thao tác chạm, chuột,
  bố cục dọc/ngang, đổi tiếng Việt/Anh, lưu trữ bị chặn hoặc chỉ đọc, hiển thị
  FPS khi ảnh thay đổi, khi đứng yên và khi ẩn/hiện thẻ.
- Chromium với `target/debug/winmng` và X11 tách biệt: JPEG và H.264 Rust
  trực tiếp/qua relay đều đổi tỷ lệ, độ phân giải trên cùng kết nối và nối lại
  sau 2.008–2.021 ms. Hai lượt JPEG kiểm tra thêm ảnh xem trước, PNG/JPEG,
  ghi và đọc WebM, Chỉ xem, clipboard, truyền tệp, tạm dừng và hết phiên.
  Các bài kiểm tra trình duyệt chung, Remote và Chỉ xem đều đạt.
- Đã chạy lại bản debug ở cổng 8989 với dữ liệu thử cũ; cấu hình và mật khẩu
  không đổi. Truy cập từ máy chủ qua địa chỉ LAN và Tailscale: `/monitor` trả
  303 trước đăng nhập và 200 sau đăng nhập, đủ 9 mục, một bảng thống kê trên
  ảnh, 4 màn hình và 5 tệp JavaScript nhúng khớp nguồn. Quyền nguồn vẫn tắt.
  Chưa thử từ thiết bị di động thật, Internet, Windows hoặc GPU thật.

## Remote Desktop: Công cụ trên điện thoại/PC và độ ổn định khi chạy lâu — 2026-12-27

Giữ trang `/monitor`, thanh bên, bộ chụp theo nền tảng và giao thức hiện có.
Tách phần truyền hình, quản lý kéo chuột và lệnh nguồn trong backend Rust.
`monitor.html`, `remote_tools.html`, `static/remote-tools.js`, `static/remote-media.js`
và `static/remote-snapshot.js` cung cấp bảng **Công cụ** tiếng Việt/Anh. Các tài
nguyên được nhúng vào binary qua `src/assets.rs` và template của Monitor.
Xem cách dùng trong [README](README.md#remote-desktop-monitor).

### 46 tính năng và cải tiến trong sáu nhóm

1. **Phiên và đường truyền (8):** tạm dừng/tiếp tục; tự dừng khi ẩn thẻ;
   xoá ảnh trên thiết bị xem; lấy lại khung hình; kết nối lại thủ công; giữ
   màn hình sáng; chọn số khung chờ xác nhận; lưu Turbo và giới hạn tốc độ.
2. **Thống kê (7):** hiển thị thông số ngay trên ảnh; đo độ trễ khứ hồi;
   biểu đồ lưu lượng 60 mẫu; tổng hợp dung lượng, thời gian, số khung và
   lần nối lại; sao chép báo cáo; đặt lại bộ đếm; tra cứu encoder.
3. **Hiển thị và nhiều màn hình (9):** vừa chiều rộng; vừa chiều cao; kích
   thước gốc; căn giữa; hiện rõ điểm ảnh; tăng tương phản; lưới ảnh xem trước
   phân trang; tự cập nhật ảnh mỗi 5 giây; chuyển màn hình trước/sau.
4. **Chuột, cảm ứng và bàn phím (8):** phóng to con trỏ; tìm con trỏ; theo
   con trỏ; đảo chiều cuộn; tuỳ chỉnh tốc độ rê; chọn thời gian chạm đúp/giữ
   200/80 hoặc 420/120 ms; bảng tổ hợp phím và F1–F12; gửi đoạn văn bản UTF-8.
5. **Hình và âm thanh (6):** lưu ảnh PNG/JPEG; sao chép ảnh; Hình trong hình;
   ghi video cục bộ; tạm dừng, tiếp tục hoặc bỏ bản ghi; chỉnh âm lượng.
6. **Trao đổi dữ liệu và quản lý máy (8):** xem và gửi clipboard thủ công;
   đồng bộ văn bản mới khi đang dùng thẻ; chọn và tải tệp về; tải nhiều
   tệp lên có xác nhận, tiến độ và huỷ; khóa phiên; đăng xuất; hẹn tắt hoặc
   khởi động lại máy; huỷ lịch. `static/file-picker.js` hỗ trợ `readOnly`.

### Các lỗi đã sửa

- `backend.rs`, `remote_stream.rs`, `remote_h264.rs`: mỗi người xem giữ một
  bộ mã hoá. Bỏ qua ảnh lặp và thay đổi byte đệm, giảm tần suất chụp khi ảnh
  tĩnh. Mặc định 30 FPS, Fast 120 FPS/chất lượng 30, Turbo 60 FPS/chất lượng
  90. Đổi FPS, chất lượng hoặc cấu hình nhanh sẽ tắt hai chế độ này.
- Nhận ACK trong khi ghi WebSocket, xử lý cả ACK đến trước khi ghi xong;
  tách hạn gửi 12 giây và chờ ACK 5 giây. Giới hạn 24 MiB/khung và 48 MiB
  dữ liệu mã hoá đang xử lý/người xem. Tối đa bốn luồng chụp. Đổi encoder
  H.264 tạo lại khung đầu độc lập. Các lựa chọn GPU chia sẻ thời hạn khởi
  động 6 giây; dọn tiến trình lỗi và chuyển về JPEG khi cần.
- `remote_stream.rs`, `Cargo.toml`, `src/main.rs`: giải phóng bộ đệm ảnh tham
  chiếu và JPEG quá lớn khi thu nhỏ/đổi codec. Tối ưu riêng `oxideav-h264`
  ở bản debug để tránh trễ xác nhận khi thử đồng thời nhiều luồng 720p.
  Trên Linux glibc, manager có Monitor giữ ngưỡng `mmap` ở 128 KiB để giảm
  lượng bộ nhớ bị giữ lại sau nhiều lần kết nối. Áp dụng cho cả tiến trình,
  giữ nguyên `MALLOC_*` và `GLIBC_TUNABLES` có `glibc.malloc.*` do người dùng
  đặt. Không thay đổi relay, lệnh chạy một lần, musl hoặc Windows.
- `remote_input.rs`, `remote_x11.rs`, `monitor.html`: chờ vẽ thành công mới
  cho điều khiển; loại bỏ phím và thao tác cũ khi chuyển màn hình. Duy trì
  thứ tự khi dùng HTTP dự phòng. Nhả chuột tại vị trí hiện tại khi mất kết
  nối, đăng xuất hoặc thu hồi quyền; tối đa 24 lần kéo HTTP đang mở, hết
  hạn sau 60 giây bất động. Kênh điều khiển gửi ping mỗi 10 giây, đóng khi
  mất phản hồi khoảng 30 giây. Video cục bộ vẫn chạy khi bị thu hồi quyền.
  Mỗi lần kéo qua HTTP có `drag_id` riêng. Gộp yêu cầu nhả chuột lặp, thử
  nhả lại tối đa ba lần và chờ xác nhận trước khi kéo tiếp. Gói nhả cũ tới
  muộn không làm gián đoạn lần kéo mới. Đã thử gọi hàm nhả chuột 1.000 lần.
- `src/auth.rs` và backend gắn luồng âm thanh với phiên đăng nhập, dừng khi
  hết hạn hoặc tắc truyền. Giới hạn clipboard ở 4 MiB UTF-8. Bỏ kết quả xin
  quyền cũ khi đổi màn hình, giới hạn chờ tạo/sao chép ảnh ở 10 giây và dọn
  ảnh xem trước. Bản ghi chỉ có hình, tối đa 10 phút hoặc 128 MiB.
- Nén ảnh trong Web Worker dùng `ImageBitmap` và `OffscreenCanvas`, giữ
  `canvas.toBlob()` dự phòng. Dừng tác vụ và đóng worker khi xong, ngắt luồng
  hoặc hết thời gian. Đóng Hình trong hình khi ẩn thẻ không còn mở thừa
  một luồng hoặc ngắt quá trình tự kết nối lại.
- `monitor.html`, `static/remote-tools.js`: khi WebSocket đóng ngoài dự kiến,
  kiểm tra phiên bằng `HEAD /api/rdp/settings` trong lúc chờ nối lại. HTTP
  401 dừng vòng lặp thử lại, xoá ảnh, đóng trình chọn tệp và cho phép lưu
  bản ghi cục bộ trước khi đăng nhập lại. Lỗi mạng và HTTP 403 không buộc
  đăng nhập. Huỷ kiểm tra cũ khi đổi luồng để tránh đóng nhầm luồng mới.
- `remote_power.rs`, `src/config.rs`: `allow_power` mặc định tắt, chỉ nhận
  từ cấu hình cục bộ khi khởi động. API yêu cầu đăng nhập, `allow_input`,
  `allow_power`, đích tường minh và xác nhận. Tắt/khởi động lại sau 60 giây.

### Kiểm chứng cục bộ

- `cargo fmt --all -- --check`, Clippy với `-D warnings`, `cargo build --locked`
  và kiểm tra binary độc lập đạt. Rust **350 đạt**; Node **471 đạt, 2 bỏ qua**
  (công cụ build Windows). Đã kiểm tra kiểu với `cargo check` cho
  `x86_64-pc-windows-gnu` và `x86_64-unknown-linux-musl`.
- X11 tách biệt: JPEG trực tiếp/relay, đổi kích thước, kéo và nhả nhiều nút.
  Khi chặn video hơn 6 giây, kênh điều khiển vẫn phản hồi trong 25–27 ms
  ở hai lần đo trực tiếp và qua relay. Đã giải mã
  H.264 Rust và FFmpeg/libx264, kiểm tra khung đầu, khung phụ thuộc và JPEG
  dự phòng. Chromium kiểm tra JPEG và H.264 Rust trực tiếp/relay, nối lại
  khoảng 2 giây, thao tác cảm ứng và chuột, giao diện tiếng Việt, ghi và
  giải mã WebM, clipboard, truyền tệp Unicode và Chỉ xem.
- `tests/remote_tools_browser.cjs`: đã tái hiện việc tự mở lại WebSocket
  sau khi đăng xuất ở bản cũ. Bản sửa vượt qua kiểm tra trực tiếp và qua
  relay: dừng nối lại, xoá ảnh, vẫn lưu được WebM, bấm **Đăng nhập lại**
  về đúng trang của manager. Cả hai lượt nối lại do ngắt mạng mất 2.010 ms.
  Ở 640×480, thời gian lưu PNG/JPEG đo trên Chromium là 140/96 ms trực tiếp
  và 144/46 ms qua relay; đã kiểm tra dữ liệu ảnh từ worker và clipboard.
- `tests/remote_encoder.test.cjs` và `tests/remote_tools_lifecycle.test.cjs`:
  phản hồi 401 cũ khi tìm màn hình không đóng luồng thay thế. Sau khi kết
  thúc phiên, quyền giữ màn hình sáng được trả lại dù cấp muộn, kết quả đọc
  clipboard đến muộn bị bỏ qua và lịch làm mới ảnh xem trước đã dừng.
- `tests/remote_soak_smoke.cjs`: chạy 4 luồng Xvfb, mỗi codec 2 luồng, thay
  màu toàn màn hình và luân phiên ngừng ACK. `SOAK_SECONDS` nhận 60–1800,
  `SOAK_SIZE` nhận `192x128`, `640x480` hoặc `1280x720`. Giới hạn mức tăng
  so với lần đo đầu: RSS 32 MiB, 8 mô tả tệp, 8 luồng hệ điều hành. Kết quả
  trên manager Linux glibc, không đặt biến môi trường tuỳ chỉnh bộ nhớ:
  - 640×480 trong 180,02 giây: 1.451 khung mỗi codec, 1.385 khung H.264 phụ
    thuộc, 64/64 kết nối khôi phục. RSS 44.748 → 48.380 KiB; mô tả tệp
    21 → 20; luồng 8 → 8. Kết nối điều khiển im lặng hết hạn sau 30,04 giây.
  - 1280×720 trong 600,28 giây: 2.234 khung mỗi codec, 2.131 khung H.264 phụ
    thuộc, 202/202 kết nối khôi phục. RSS 69.324 → 73.384 KiB, đỉnh đo được
    74.580 KiB; mô tả tệp 21 → 20; luồng 9 → 10. Ở các luồng vẫn xác nhận,
    khung chờ ACK lâu nhất được quan sát là 2.460 ms. Kết nối điều khiển
    im lặng hết hạn sau 30,03 giây. Chưa đo phiên nhiều giờ.
- Cổng 8989 đang chạy đúng `target/debug/winmng` đã kiểm tra. Giữ nguyên
  cấu hình và mật khẩu thử nghiệm. Từ máy chủ qua địa chỉ LAN và Tailscale:
  `/login` trả 200; `/monitor` trả 303 trước đăng nhập, 200 sau đăng nhập;
  `HEAD /api/rdp/settings` trả 401 rồi 200; API liệt kê 4 màn hình. Đối chiếu
  nội dung 5 tệp nhúng với mã nguồn: `remote-tools.js`, `remote-media.js`,
  `remote-snapshot.js`, `file-picker.js`, `settings.js`. Chưa thử từ Internet.
- Chưa thử Android/iOS vật lý, Windows thực hoặc GPU thật. Linux chưa hỗ trợ
  truyền micro. Chỉ kiểm tra điều kiện cho phép và xác nhận lệnh nguồn,
  không thực hiện lệnh nguồn trên máy đang dùng.

## Sửa Remote Desktop FPS, direct touch/native mouse, module UI, Lua — 2026-12-24

- `src/features/monitor/backend.rs`: tối ưu FPS Remote Desktop lên 30-50 FPS:
  - Mặc định FPS: 25 → 30; **Fast mode**: 60 FPS, chất lượng 90, preset ultrafast.
  - **Turbo mode** mới: gửi mọi khung hình ngay lập tức (không chờ FPS), chỉ
    sleep 1ms giữa các khung, frame_window = 4 cho pipelining. Bật qua tuỳ chọn
    **Turbo mode** trên thanh cài Remote.
  - `frame_window` mặc định: 1 → 4 khi bật turbo mode.
- `src/features/monitor/monitor.html`: tối ưu trực tiếp (direct touch/native mouse):
  - Chuột: giảm độ trễ từ 30ms/24ms xuống **16ms** (~60fps) cho mousemove và
    nhấn/chụp; gửi trực tiếp qua WebSocket input khi socket sẵn sàng (bỏ qua
    hàng đợi HTTP), fallback về hàng đợi khi socket chưa sẵn sàng.
  - Chạm: giảm tapWindow từ 420ms xuống **200ms**, dragHold từ 120ms xuống
    **80ms** để phản hồi nhanh hơn trên thiết bị cảm ứng.
  - Giao diện mới: nút **Turbo mode** trên thanh cài Remote Desktop.
- `src/features/monitor/monitor.html`: đơn giản hóa trang chi tiết module:
  - Tab module chỉ hiện giao diện module (index.html trong iframe) kèm theo
    theme chính của WinMNG và topbar. Không còn nút quay lại kho module, không
    có tab Cấu hình/Tệp/Đầu ra/Cập nhật ZIP.
  - Nếu module không có GUI, hiện thông báo lỗi thay vì iframe trống.
- `src/features/modules/lua.rs` (m mới): nhúng Lua 5.4 runtime (không JIT) vào
  binary. Biên dịch `main.lua` thành bytecode và chạy vài trăm miligiây. API
  toàn cục `winmng`: `call_api`, `get_config`, `set_config`, `call_action`,
  `list_files`, `read_file`, `write_file`, `open_terminal`, `open_file_manager`.
- `modules/qemu-emulator/` (m mới): module máy ảo QEMU thử nghiệm chạy qua Lua.
  Chứa `main.json` (manifest), `main.lua` (logic), `index.html` (giao diện).
  Các chức năng: phát hiện QEMU, khởi động/tắt VM, chọn đĩa, mở terminal,
  quản lý tệp.
- `src/features/modules/app_module_detail.html`: viết lại trang chi tiết module
  thành giao diện đơn giản (iframe toàn màn hình, không tab phụ).
- `tests/modules_ui.test.cjs`, `tests/files_picker_integration.test.cjs`:
  cập nhật kiểm thử cho giao diện module đơn giản mới.
- Kiểm chứng: `cargo fmt --all -- --check`, `cargo clippy --all-targets --locked
  -D warnings`, `cargo test --locked` **329 đạt**; Node `tests/*.test.cjs`
  **415 đạt, 2 bỏ qua**. Debug server `2.0.14` chạy lại với binary mới, HTTP
  `/login` 200, `config.json` giữ nguyên.
- Giới hạn: chưa kiểm Chromium thật sau sửa HTML (cần Xvfb/Chromium), chưa
  kiểm điện thoại vật lý hoặc kéo desktop Windows. Lua API gọi API WinMNG chưa
  kết nối thực (placeholder), cần tích hợp backend khi có yêu cầu cụ thể.

## Đã công bố v2.0.14 — 2026-12-24

- [WinMNG v2.0.14](https://github.com/assnssters/fmngweb/releases/tag/v2.0.14)
  là bản Latest, tag trỏ tới `68be2475076879dbf846f4c013635f3c059c0475`
  (commit `fix: update Cargo.lock for version 2.0.14`).
  Remote Desktop thêm giới hạn **6 giây** connect và **12 giây** first-frame,
  reconnect sau 2 giây; độ trễ giữ phím Remote giảm từ 400 ms xuống 200 ms.
  Đủ 8 tài sản: 4 binary (Linux/Windows x64/ARM64) và 4 bộ cài (Linux `.sh`,
  Windows `.msi` x64/ARM64), tải công khai và khớp SHA-256 GitHub.
- [CI static binaries](https://github.com/assnssters/fmngweb/actions/runs/51400139927)
  và [CI installers](https://github.com/assnssters/fmngweb/actions/runs/51400139695)
  đều đạt trên tag `v2.0.14`. Lượt `Native Rust client` riêng thất bại vì
  `client/` đã bị bỏ ở `04c6af2`; không ảnh hưởng 8 tài sản phát hành.
- Giữ nguyên v2.0.13 và các bản cũ không đổi. Chi tiết thay đổi xem mục
  "Sửa thời gian chờ Remote Desktop và độ trễ giữ phím" bên dưới.

## Đã công bố v2.0.13 — 2026-12-23

- [WinMNG v2.0.13](https://github.com/assnssters/fmngweb/releases/tag/v2.0.13)
  là bản Latest, tag trỏ tới `942e70e0b7b92a00c427335d5059f01606149c08`.
  CLI cập nhật MSI chạy nền và tự khởi động lại WinMNG; Remote mobile hỗ trợ
  zoom 600%, cuộn hai ngón và kéo hai-chạm không click trước. Chạm đơn vẫn
  chờ 420 ms để phân biệt với kéo.
- [CI binary trên main](https://github.com/assnssters/fmngweb/actions/runs/51365352363)
  và [trên tag](https://github.com/assnssters/fmngweb/actions/runs/51369084066)
  đều đạt 6 job. Bốn binary phân phối lấy từ lượt trên main đúng SHA của tag.
  Đã kiểm H.264 Rust trên bốn target, terminal Unicode/resize trên Windows
  x64 và ARM64, agent chạy khác session từ LocalSystem trên Windows x64.
- [CI bộ cài trước công bố](https://github.com/assnssters/fmngweb/actions/runs/51365414676)
  đạt cả bốn nền tảng. Mỗi máy Windows chạy 30 test helper native, cài mới với
  root Unicode có khoảng trắng, rồi nâng cấp từ MSI v2.0.1 thật đã đối chiếu
  SHA-256. CMD thoát sau 0,31 giây (x64) và 0,25 giây (ARM64) khi worker SYSTEM
  còn ở `queued`. Ở lượt riêng qua WinMNG Shell, DELETE ConPTY trả HTTP 200
  trong khi cập nhật chưa xong. Cả hai cách đạt `completed`, khởi động lại
  service và đăng nhập thành công, giữ nguyên lựa chọn MSI, cấu hình, hash,
  ID, relay, module và dữ liệu thử từng byte. UI, repair, upgrade và uninstall
  cũng đạt. Chưa kiểm toàn bộ đường tự restart console-only trên Windows thật.
- Đã đối chiếu bảng MSI `Upgrade`, `ServiceInstall`, `Registry` và điều kiện
  cài trên gói x64/ARM64 v2.0.1 và v2.0.13. `WinMNG` chạy với `StartType=2`
  (tự khởi động cùng Windows), LocalSystem. CI kiểm lại `StartMode=Auto` và
  `Running` sau cài/nâng cấp; chưa thử tắt và bật lại máy vật lý. README và
  ghi chú phát hành bổ sung cách cài đè và kiểm tra bằng `sc.exe qc WinMNG`.
- Bản nháp và bản công khai ban đầu đã được tải lại, xác minh đủ 8 tệp so với
  SHA-256 GitHub, ZIP artifact CI, kiến trúc, liên kết tĩnh, phiên bản và nội
  dung bộ cài. MSI chỉ chứa hai bản `winmng.exe` giống nhau cho console/service.
  Linux ARM64 chạy `--version` trên máy x64 qua QEMU; CI cài/gỡ trên ARM64 thật.
- Hai lượt tự động [theo tag](https://github.com/assnssters/fmngweb/actions/runs/51369084047)
  và [sau công bố](https://github.com/assnssters/fmngweb/actions/runs/51369086172)
  đều đạt đủ 5 job, gồm hai lần kiểm chứng lại nâng cấp qua CMD và Shell trên
  mỗi kiến trúc Windows. Đã tải lại sau từng lượt. Bốn bộ cài cuối khớp từng
  byte với artifact CI `51369086172`, 8 tệp tải công khai khớp SHA-256 GitHub.
  Hai MSI được build lại; 6 tệp còn lại giữ nguyên digest. Binary rời so với
  bản trong bộ cài chỉ khác ngày build libjpeg-turbo và trên Windows có thêm
  thời gian liên kết cùng GUID debug. Linux x64 đạt check/install/version/
  standalone/uninstall trong home và prefix tạm có Unicode, giữ dữ liệu sau gỡ.
  Đã đối chiếu các tag cũ và 12 release trước cùng tài sản: không thay đổi.
- Cục bộ: **328 Rust, 427 Node đạt, 2 bỏ qua**, formatting, Clippy nghiêm ngặt
  và debug build đạt. Máy chủ debug `2.0.13` tiếp tục chạy đúng binary với root
  tạm, HTTP `/login` 200, API chưa đăng nhập 401, `config.json` giữ nguyên.
  Binary musl x64 từ CI đạt standalone, Chromium desktop/mobile/IME và Remote,
  cuộn/kéo trên X11 trực tiếp và qua relay, kiểm nhấn–di chuyển–nhả và không
  click thừa sau 500 ms. Chromium tự kết nối lại sau khi chủ động ngắt và nhận
  hình mới: JPEG trực tiếp khoảng 2,01 giây, H.264 Rust qua relay khoảng 2,01 giây.
- Giới hạn: chưa kiểm điện thoại Android/iOS vật lý hoặc kéo trên desktop Windows.
  Stress chặn đọc video hơn 6 giây vẫn lỗi ở yêu cầu giữ nguyên socket. `ss` ghi
  `FIN-WAIT-1` với 2.609.081 byte còn đợi gửi, phù hợp thời hạn gửi 5 giây đã
  có từ `f2b3e66`. Input độc lập vẫn tới X11. Giữ nguyên timeout và assertion.
  Relay vẫn dùng chung origin, xem `SECURITY.md`.
- [Workflow Native Rust client](https://github.com/assnssters/fmngweb/actions/runs/51369084043)
  riêng thất bại trên tag vì `client/Cargo.toml` và `client/Cargo.lock` đã bị
  bỏ ở `04c6af2`. Không có APK hay ứng dụng native riêng trong 8 tệp phát hành.

## Sửa thời gian chờ Remote Desktop và độ trễ giữ phím — 2026-12-24

- `src/features/monitor/monitor.html`: thêm hai giới hạn thời gian cho luồng hình
  Remote Desktop: **6 giây** từ khi mở WebSocket `/ws/rdp` đến khi bắt tay
  (`onopen`), và **12 giây** từ `onopen` đến khi vẽ khung hình đầu tiên
  (JPEG hoặc H.264). Hết thời gian nào cũng kết nối lại sau 2 giây như trước.
  Đã thay `recoverFrame` bằng `streamError`, huỷ toàn bộ timer khi dừng/đóng
  stream, và đóng socket ngay nếu tay giữa tay để tránh treo khi chối tay bàn tay.
- Giảm độ trễ ban đầu khi giữ phím trên thanh điều khiển Remote từ 400 ms xuống
  200 ms; lặp lại giữ nguyên 70 ms.
- Kiểm chứng: `cargo fmt --all -- --check`, `cargo clippy --all-targets --locked
  -D warnings`, `cargo test --locked` **328 đạt**; Node `tests/*.test.cjs`
  **427 đạt, 2 bỏ qua**. Debug server `2.0.13` chạy lại với binary mới, HTTP
  `/login` 200, `config.json` giữ nguyên.
- Giới hạn: chưa kiểm Chromium thật sau sửa HTML (cần Xvfb/Chromium), chưa
  kiểm điện thoại vật lý hoặc kéo desktop Windows.

## Chuẩn bị phát hành v2.0.13 — 2026-12-23

- Theo yêu cầu phát hành mới, tăng package/lockfile lên `2.0.13`; sẽ push mã,
  tạo tag/release mới trên GitHub sau kiểm tra. Không thay tag/release v2.0.12
  hoặc các bản cũ; các ghi chú chưa phát hành bên dưới là lịch sử trước yêu cầu này.
- Bao gồm CLI MSI silent nền/tự restart, giữ dữ liệu và lựa chọn MSI từ v2.0.1;
  mobile zoom 600%, cuộn hai ngón và kéo hai-chạm không có click trước.
  Chạm đơn vẫn chờ 420 ms; chưa đổi sang phương án giữ–rê vì chưa được xác nhận.
- Các kết quả Linux/cross-build trước phát hành được ghi ở các mục bên dưới.
  Chỉ công bố kết quả native Windows và tài sản phân phối sau khi CI thực sự đạt.
  Giữ nguyên mật khẩu/hash, ID, relay, module và dữ liệu thật.
- Kiểm lại cây `2.0.13`: **323 Rust, 421 Node đạt/2 skip**, formatting và Clippy
  Linux all-target nghiêm ngặt đạt. Debug build, standalone, Chromium desktop/
  mobile/IME và remote gesture smoke đạt; server debug `2.0.13` đã chạy bằng
  cùng root tạm, HTTP 200/API chưa đăng nhập 401, cấu hình giữ nguyên từng byte.
- Focused input X11 thật trực tiếp/qua relay và Windows GNU production-bin
  Clippy nghiêm ngặt đạt lại. CI bộ cài thêm gate helper Windows native và hai
  lượt nâng cấp từ **MSI v2.0.1 đã phát hành**, kiểm digest GitHub trước khi dùng:
  CMD thoát khi worker còn chạy và `-FromShell` yêu cầu DELETE ConPTY 200 khi
  status còn nonterminal. Chạy trước các smoke MSI cũ để không vướng registry
  rỗng từ uninstall; giữ nguyên preflight và không dọn cưỡng bức khi thất bại.
- Lượt CI đầu trên commit `16cea9f`: bốn binary native, H.264 từng target,
  terminal Windows và script build Rust-only đạt; **chưa đạt cả workflow**.
  Node Linux phát hiện test mock giả định `/tmp/opencode` tồn tại; CI MSI cả
  hai kiến trúc chạy helper Rust native đạt nhưng dừng ở lỗi đọc identity trong
  harness PowerShell, chưa thực hiện nâng cấp. Không công bố release từ lượt này.
- Rà soát trước công bố phát hiện tham số MSI cần serializer riêng để giữ đúng
  `WINMNG_PASSWORD=""` và `DATADIR="đường dẫn có khoảng trắng"`; không dùng quy
  tắc `.args()` CRT cho public properties. Đang sửa và bổ sung fresh-install
  native gate; chỉ ghi hoàn tất sau khi kiểm tra mật khẩu/dữ liệu thực sự đạt.
- Harness PowerShell đã chặn output phụ từ COM `Execute`/`Close` và xác minh
  identity có đúng một object/schema trước khi so version. Thêm `-FreshInstall`
  để bỏ baseline, kiểm `--root` Unicode/có khoảng trắng, MSI service/PATH mặc
  định và fixture nguyên byte; success-only cleanup, không khôi phục PATH thô.
- Đã thay serializer MSI bằng một `raw_arg` đã kiểm tra đường dẫn và giới hạn
  toàn command line 32.767 UTF-16 units, giữ literal empty-password/property
  quotes và backslash; không gọi shell. Thêm native `GetCommandLineW` probe
  kiểm đúng chuỗi tới process (không gọi MSI), case injection/Unicode/giới hạn.
  **328 Rust, 427 Node đạt/2 skip**, build/standalone, formatting, Linux strict
  all-target và Windows GNU production lint/cross-link đạt sau sửa; temp fallback
  của mock cũng đã kiểm trong môi trường không có `/tmp/opencode`.
- Commit `c75b0f5`: [CI binary](https://github.com/assnssters/fmngweb/actions/runs/51359957915)
  đạt cả 6 job. [CI bộ cài](https://github.com/assnssters/fmngweb/actions/runs/51360082321)
  đạt Linux và hai bước Windows x64/ARM64: cài mới với root Unicode có khoảng
  trắng và nâng cấp service từ v2.0.1 qua CMD. Bước `-FromShell` dừng trước khi
  mở Shell vì PowerShell trả nhiều đường dẫn Node.js cho `Start-Process`.
  Đã chọn ứng dụng đầu tiên theo PATH và kiểm thử bằng hai đường dẫn giả;
  cả 35 kiểm thử installer cục bộ đạt. Vẫn yêu cầu đóng ConPTY khi đang cập nhật.

## Remote mobile: kéo hai-chạm không click nhầm trước khi kéo — 2026-12-23

- `src/features/monitor/monitor.html`: không gửi click ngay ở lần chạm đầu.
  Giữ chạm đơn trong cửa sổ phân loại 420 ms; nếu lần chạm thứ hai chuyển
  sang giữ/rê thì tiêu thụ cả hai chạm, chỉ gửi nhấn–di chuyển–nhả tại con
  trỏ đang giữ. Không có click mở/chọn nhầm tab/cửa sổ trước thao tác kéo.
- Chạm đơn vẫn click đúng một lần tại tọa độ đã lưu; hai chạm nhanh vẫn
  nhấp đúp, không để lại timer/click thứ ba. Lần chạm thứ hai giữ từ 120 ms
  hoặc rê hơn 3 px bắt đầu kéo; dùng cả thời gian thực lúc lift nếu timer
  bị trễ. Hủy/chuyển stream/mất điều khiển/blur hoặc thêm ngón sẽ hủy click
  chờ; không để click trễ lọt vào desktop mới. Giữ cuộn/pinch và zoom 600%.
- `README.md` ghi rõ kéo không có click trước và độ chờ phân loại chạm đơn.
  Debug đã build, **323 test Rust**, **421 test Node đạt, 2 skip** (gồm 39 test
  gesture), Clippy nghiêm ngặt Linux all-target và Windows GNU production binary,
  standalone cùng Chromium desktop/mobile/IME đều đạt. Windows all-target test
  `--no-run` cross-compile/link đạt với hai cảnh báo helper file-manager có sẵn;
  không suy ra runtime Windows từ cross-check hoặc test Linux.
- Chromium remote smoke và input X11 cô lập **trực tiếp/qua relay** đều đạt:
  chạm đơn trì hoãn, nhấp đúp nhanh, kéo/giữ/hủy không click trước và sau,
  chỉ đúng một cặp nhấn–nhả native, con trỏ di chuyển khi nút trái đang giữ.
  Kiểm thêm 500 ms sau lift/cancel để bắt click thừa; test deadline 419/420/421 ms,
  timer bị trễ và hủy theo lifecycle/stream. Các lượt native tập trung này không
  chạy capture/network stress và không xóa giới hạn stress đã ghi bên dưới.
- Đã thay server phát triển bằng binary debug mới tại
  `http://127.0.0.1:28765/login`: đúng inode vừa build, HTTP 200, API chưa đăng
  nhập 401; `config.json` cùng root tạm giữ nguyên từng byte so với baseline.
  Chưa kiểm Android/iOS vật lý. Không tăng version, commit/push hay đổi release.

## CLI cài MSI silent nền và tự khởi động lại — 2026-12-23

- Thêm `winmng.exe --install-msi FILE [--root PATH] [--msi-log FILE]` cho
  CMD đã elevated hoặc WinMNG Shell có quyền admin/LocalSystem. Luôn `/qn`,
  `/norestart`, không mở UAC/UI; CLI trả về sau khi worker nhận việc, không
  chờ cài xong. In đường dẫn tuyệt đối tới `status.json` và log; chỉ trạng
  thái `completed` xác nhận MSI thành công **và** WinMNG đã khởi động lại.
- `src/windows_installer.rs`: SCM tạo worker LocalSystem tạm, độc lập với
  Job/process của terminal và service đang nâng cấp. Stage riêng executable,
  MSI và kế hoạch dưới ProgramData, ACL chỉ Administrators/SYSTEM; kiểm tra
  họ WinMNG/kiến trúc của MSI, chặn cập nhật đồng thời và tự xóa đăng ký
  worker. Giữ status/log/worker image để chẩn đoán, xóa bản MSI/kế hoạch tạm
  khi kết thúc; không xóa MSI nguồn. `--msi-log` chỉ xuất bản sao ra **file
  mới** sau giao dịch, không cho msiexec ghi vào đường dẫn do caller chọn.
- Giữ native major-upgrade/AppSearch từ MSI v2.0.1: đọc registry 64-bit theo
  kiến trúc, giữ `INSTALLFOLDER`, `DATADIR`, service/PATH kể cả lựa chọn `0`.
  Upgrade không truyền đè bốn thuộc tính này, không gọi setpass/reset-ID hay
  thêm/xóa relay; không di chuyển/hợp nhất dữ liệu console với service. Root
  truyền vào/từ Shell phải khớp DATADIR khi MSI đã chọn service. Kiểm tra cả
  cấu hình SCM thực tế (executable, LocalSystem, mode/root), không coi registry
  cũ là bằng chứng sở hữu service được cài tay.
- `src/main.rs`, `src/common/process.rs`, `src/features/shell/backend.rs`:
  dispatch installer trước runtime/config; Shell mới mang PID, creation time,
  root, tham số, desktop và stop-event. Worker chỉ dừng sạch đúng console đã
  xác minh, chờ launcher/agent thuộc console thoát và restart bằng token/session/
  desktop gốc; không kill theo tên. Readiness một lần được lấy khỏi environment
  trước khi tạo thread; bản restart không tự bàn giao LocalSystem lần nữa.
  Ghi status retry hữu hạn khi reader khóa file; lỗi xuất trạng thái sau MSI
  không được bỏ qua restart, lỗi MSI vẫn báo thất bại dù khôi phục app thành công.
- `README.md`, `installer/windows/README.md` có cách dùng/giới hạn cho binary
  cũ. Thêm source regression và smoke Windows cô lập với `-PreviousMsi` để
  kiểm nâng cấp thật từ bản cũ, Unicode roots, config/hash/ID/modules/relay
  giữ nguyên từng byte; `-FromShell` yêu cầu DELETE ConPTY thành công khi
  updater còn chạy rồi theo dõi kết quả độc lập, không hạ điều kiện để báo đạt.
- Kiểm chứng đã hoàn tất: **323 test Rust**, **415 test Node đạt, 2 skip**;
  formatting/whitespace, standalone nhúng và Chromium desktop/mobile/IME đạt.
  Windows GNU strict Clippy cho binary đạt; all-target check/Clippy và link
  test `--no-run` đạt với hai cảnh báo dead-code helper file-manager có sẵn.
  Thêm 12 test Windows helper (quote/path/service config, log xuất create-new,
  giới hạn JSON, status thay thế nguyên tử và khóa file/retry/timeout); đã
  cross-compile/link nhưng **chưa chạy** các test Windows này. PowerShell chỉ
  parse/refusal Linux và bridge giả lập, không thực thi MSI trong các test đó.
- **Giới hạn:** chưa chạy native Windows/MSI/SCM/ConPTY, đóng CMD thật hay
  nâng cấp MSI v2.0.1 thật trong đợt này. Test source/cross-check không chứng
  minh các đường chạy đó. Binary cũ không có cờ CLI/handoff mới: gọi bằng
  standalone executable mới; console cũ phải dừng thủ công. Không tăng version,
  commit/push hoặc thay tag/release v2.0.12; giữ toàn bộ thay đổi mobile trước đó.

## Remote mobile: zoom 600%, cuộn hai ngón và kéo hai-chạm — 2026-12-23

- `src/features/monitor/monitor.html`: nâng giới hạn zoom từ 400% lên **600%**,
  đồng bộ thanh trượt/nút/chụm hai ngón/Ctrl+wheel; giữ Fit và điểm neo zoom.
- Cuộn hai ngón nhận đúng ID dù thứ tự hoặc nhịp cập nhật khác nhau; phân biệt
  với pinch, giữ pinch có một ngón làm điểm neo. Swipe ngắn không bị mất ở lúc
  nhấc tay; đặt con trỏ thật trước khi gửi wheel để cuộn đúng vị trí đang trỏ.
  Rung nhẹ không biến thành cuộn/click nhầm; ngón còn lại sau lift không rê chuột.
- Kéo tab/cửa sổ bên trong desktop: chạm hai lần gần nhau, giữ lần thứ hai rồi
  rê ngón tay. Nới khoảng nhận hai-chạm lên 420 ms/40 px; giữ 120 ms hoặc rê
  hơn 3 px sẽ nhấn chuột tại con trỏ ban đầu, rồi mới di chuyển. Khoảng chờ ngắn
  vẫn cho phép ngón thứ hai tham gia cuộn/nhấp phải. Nhả chuột khi lift/cancel,
  mất điều khiển hoặc đổi stream; hủy timer/input chờ để không kéo nhầm màn mới.
- Chỉ nhận contact bắt đầu trên desktop, không trộn ngón trên thanh công cụ;
  theo dõi lift/cancel ngoài vùng hiển thị và gửi nốt vị trí cuối khi tay dừng.
  Giữ thao tác một ngón kiểu bàn rê và vị trí con trỏ qua các lần nhấc tay.
  `README.md` bổ sung cách cuộn/kéo và giới hạn zoom mới; không thay giao diện,
  giao thức backend, H.264/Quality/Fast/FPS hay cấu hình/dữ liệu người dùng.
- Kiểm chứng trên debug nhúng: **303 test Rust**, **397 test Node đạt, 2 skip**;
  formatting, Clippy nghiêm ngặt, build và standalone đạt. Chromium đạt mobile
  scroll/drag/cancel/600%, chuột PC, controls/IME/xoay màn và View only. FPS và
  giải mã H.264 đạt; capture X11 thật H.264 Rust qua relay cũng đã đạt.
- Bổ sung regression gesture, vòng đời control socket và input X11 thật từ
  controller nhúng. Chế độ `NATIVE_REMOTE_GESTURES_ONLY=1` đạt trực tiếp và qua
  relay, kiểm cả hướng/vị trí wheel, nhấn trước khi kéo và cặp nhấn/nhả cân bằng;
  chế độ này **không** chạy stress capture/network. Lượt native tổng hợp cuối
  đạt JPEG, cửa sổ ACK và hai viewer/input đồng thời, nhưng vẫn lỗi kiểm tra
  backpressure sau hơn 5,9 giây dừng đọc video; chưa xác định socket đã thoát
  theo send-timeout hay hàng đợi đã cạn. Một lượt trước còn timeout frame viewer.
  Giữ nguyên assertion và không tuyên bố toàn bộ stress đã đạt.
- Đã chạy debug mới tại `http://127.0.0.1:28765/login` bằng cùng root tạm cũ:
  đúng inode binary vừa build, HTTP 200, API chưa đăng nhập 401 và `config.json`
  giữ nguyên từng byte so với baseline trước sửa; không đổi credential/ID/relay.
- Chưa kiểm máy Android/iOS vật lý hoặc kéo native Windows; backend hiện tại
  chưa hỗ trợ input Wayland. Không xử lý giới hạn origin relay dùng chung trong
  đợt này. Không tăng phiên bản, commit/push hay thay bản phát hành v2.0.12.

## Đã công bố v2.0.12 — 2026-12-23

- Đã push `main` và tag `v2.0.12` tại commit `76bb96e`; release
  [v2.0.12](https://github.com/assnssters/fmngweb/releases/tag/v2.0.12) đã công bố
  và đặt latest. Giữ nguyên tag/release cũ, không kèm cấu hình/dữ liệu riêng.
- Đủ bốn binary Linux/Windows x64/ARM64 và bốn bộ cài. CI binary `51277586749`
  đạt cả sáu job; CI bộ cài `51277586747` đạt cả năm job. Static-link, H.264
  Rust trên cả bốn target, terminal Unicode/resize Windows x64/ARM64, agent x64
  dưới LocalSystem, Linux install/uninstall và MSI UI/install/repair/upgrade/
  uninstall/service đều đạt. Không suy ra capture desktop vật lý từ các test này.
- Đã tải lại tám tài sản trước và sau công bố: digest SHA-256 GitHub khớp,
  binary đúng artifact CI, kiến trúc/phiên bản/static-link đúng; payload Linux
  đúng checksum, MSI ProductVersion `2.0.12` và cả hai payload console/service
  giống nhau. ARM64 Linux tại máy x64 chỉ chạy `--version` bằng QEMU.
- Chính binary musl x64 từ CI đạt smoke bảo mật **120 giây thực**, Chromium
  khóa manager/relay, standalone, relay HTTP/WS và desktop/mobile/IME. Capture
  X11 H.264 Rust qua relay không FFmpeg đạt, reconnect frame mới **2012 ms**.
  Native protocol/Quality/Fast và Chromium relay routing cũng đạt trên binary
  này: Q10/Q55/Q100 lần lượt 48.997/101.482/179.107 byte; sau Fast chỉnh Q55
  khôi phục đúng 101.482 byte, ACK/socket/capture slot vẫn đúng.
- Debug `2.0.12` đã thay server phát triển bằng cùng dữ liệu tạm, xác nhận đúng
  binary mới và cấu hình không đổi; `/login` HTTP 200 tại cổng 28765.
- Workflow bộ cài sau công bố `51282438432` đạt cả năm job. Đã tải và xác minh
  lại tám tài sản cuối; cả bốn bộ cài khớp chính xác artifact của lượt CI này.
  Bốn binary và hai bộ cài Linux không đổi; MSI được build lại và đã kiểm tra
  lại phiên bản/kiến trúc/static CRT cùng cả hai payload console/service.
- Bộ cài Linux x64 cuối đạt check/install/version/standalone/uninstall cục bộ
  trong prefix/home tạm; dữ liệu fixture vẫn còn sau gỡ cài đặt. Hoàn tất
  phát hành. Các giới hạn trong `SECURITY.md`, nhất là origin relay dùng chung,
  vẫn còn nguyên.

## Gia cố đăng nhập và ranh giới phiên/relay — chuẩn bị v2.0.12, 2026-12-23

- Theo yêu cầu phát hành mới, tăng package/lockfile lên `2.0.12`; giữ nguyên
  tag/release v2.0.11 và các bản cũ. Chờ CI/binary/bộ cài được xác minh trước
  khi công bố. Không đổi mật khẩu/hash, ID, cấu hình, trạng thái relay hoặc
  dữ liệu thật; toàn bộ fixture dùng thư mục tạm.
- `src/auth.rs`, `src/relay.rs`: manager và relay admin cùng chính sách
  **5 lần xác minh mật khẩu sai → khóa 120 giây → tự mở và đặt lại**. Khóa tính
  từ lần sai thứ năm, yêu cầu bị chặn không kéo dài; thành công đặt lại. Chỉ
  dùng peer TCP, không tin `X-Forwarded-For` do client khai. Hai vai trò có bảng
  riêng, tối đa 4096 IP; không đẩy khóa đang có ra khỏi bảng khi đầy.
- Đưa cả kiểm tra/ghi nhận kết quả vào worker giữ permit để request bị hủy
  không bỏ mất lượt sai. JSON/form lỗi, khác origin, quá dài và server bận
  không tính lượt. Bộ đếm chưa khóa hết hạn sau 120 giây không có lần sai mới.
  Lấy thời gian sau khi giữ mutex để không trả nhầm `Retry-After: 121` khi race.
- `src/ui/{login.html,public.js,relay_admin.html}`: HTTP 429 + `Retry-After`,
  đếm ngược Anh/Việt, chặn submit lặp, dùng deadline đơn điệu qua lifecycle
  trang, không lưu mật khẩu/bộ đếm và không tự gửi lại khi hết hạn. Manager
  render nút disabled ngay từ HTML khi refresh trong khóa; relay GET admin
  không công bố khóa, nhưng lần submit tiếp theo vẫn bị server chặn đúng hạn.
- `src/auth.rs` và entrypoint WebSocket terminal/desktop/input/metrics/QEMU:
  `SessionLease` hủy socket khi logout, eviction hoặc hết hạn tuyệt đối 12 giờ.
  Dọn controller/permit, bỏ input chưa thực hiện; giữ PTY tồn tại độc lập.
  Agent desktop riêng vẫn dùng xác thực riêng, không buộc cookie manager.
- `src/main.rs`: bootstrap web chỉ cho peer loopback; chờ lưu/công bố mật khẩu
  rồi mới khởi động relay client. Đặt mật khẩu trước khi công khai qua proxy,
  vì proxy loopback không chứng minh người dùng đang ở máy cục bộ.
- Relay giữ IP thật, lọc cookie admin/header/token riêng khi chuyển tiếp HTTP
  và WS, chặn `Set-Cookie` dành riêng cho relay admin từ manager. Settings
  xác thực trước khi đọc JSON, giới hạn 16 KiB; login 32 KiB vẫn nhận mật khẩu
  4096 byte sau giải mã, kể cả JSON escape lớn hơn giới hạn 8 KiB cũ. Cookie
  admin luôn có Secure với TLS thực; trang/API/lỗi riêng không cache, nosniff
  và referrer same-origin, không ghi đè chính sách nội dung từ manager.
- Giới hạn control relay: 2056 socket suốt vòng đời, tối đa 8 chờ hello, deadline
  hello tuyệt đối 10 giây không gia hạn bởi ping/gói lạ; waiter stagger vẫn giữ
  slot. Trần tạo bản ghi mới 8192, kiểm tra lại nguyên tử sau stagger; không
  xóa/cắt state cũ để lấy chỗ, ID cũ vẫn reconnect khi state đã vượt trần.
  Giữ pruner offline 18 ngày, live-client 2048 và giao thức legacy/video cũ.
- Kiểm chứng cục bộ trên cây hợp nhất:
  - Formatting, whitespace và Clippy `--all-targets --locked -D warnings` đạt;
    **303 test Rust**, **378 test Node đạt, 2 skip theo điều kiện môi trường**;
    `cargo build --locked` đạt.
  - `security_smoke.cjs` đạt với **120 giây thực**: direct/relay, không kéo dài
    khóa sát hạn, reset khi thành công, khóa admin độc lập, chống IP header giả,
    body settings và bootstrap trước đăng ký. Cho request tạo mật khẩu 90 giây
    riêng trong harness debug; timeout 8 giây cũ không đủ trên máy build bận.
  - Chromium 159: khóa manager/relay, đổi EN/VI, reload, pageshow/history,
    chặn submit lặp, không lưu credential/tự retry; virtual UI expiry 2/2 vẫn
    bị server chặn. Không gọi đây là kiểm chứng khôi phục bfcache thật.
  - Standalone, relay HTTP/WS và Chromium desktop/mobile/Telex đạt. Smoke relay
    sửa giả định bỏ DISPLAY là không có màn hình: discovery tìm được X11 khác.
    Fixture Linux nay lọc provider không có trên Linux và xác nhận list rỗng,
    không sửa production capture hay bỏ assertion để báo đạt.
  - Chromium capture X11 thật H.264 Rust qua relay đạt: pixel xanh lá/xanh dương,
    idle 6,25 giây, scale/resolution trên cùng socket và frame mới sau reconnect
    **2006 ms**. Native Quality/Fast qua relay và FPS source/WebCodecs cũng đạt;
    giữ `oxideav-h264` và hành vi Quality/Fast/FPS của v2.0.11.
  - Windows GNU all-target check đạt với hai cảnh báo dead-code helper test
    file manager có sẵn; không suy ra runtime Windows/MSVC/ARM64 hay GPU thật.
  - Kiểm tra xóa folder module phát hiện helper theo dõi process cần cùng cfg
    với monitor; thêm cfg và chỉ cho phép lease không dùng khi mọi module WS
    đều bị bỏ. Cả 7 cấu hình bỏ từng module/bỏ hết đều qua Clippy nghiêm ngặt,
    HTTP/template và kiểm tra registry. Không nới Clippy của bản đầy đủ.
  - Build lại bản đầy đủ sau kiểm tra module; 303 Rust, Clippy, standalone,
    relay, Chromium khóa và smoke 120 giây thực đạt lại. Server debug cuối đã
    chạy tại `http://127.0.0.1:28765/login` với cùng root tạm; `/login` HTTP 200,
    API chưa đăng nhập 401. Xác nhận process dùng đúng inode binary mới và
    `config.json` giữ nguyên từng byte; không dừng process không thuộc lượt này.
- **Còn mở, mức cao:** nội dung manager và trang quản trị/các máy khác vẫn
  chung origin relay. Lọc cookie không phải sandbox; cần origin quản trị riêng
  và origin riêng từng máy. Chỉ cho máy đáng tin đăng ký, dùng TLS, token đăng
  ký và giới hạn mạng/proxy có xác thực. Token đăng ký không chặn người xem
  relay; access-token nội bộ hiện chưa có cấu hình CLI/JSON để bật.
- Khóa theo IP có thể ảnh hưởng người dùng chung NAT/proxy; mọi khách đi cùng
  relay tới một manager dùng chung bucket forwarder. Counter ở RAM và reset
  khi restart; chưa phải chống DoS phân tán hay kiểm toán hết mọi lỗ hổng.
  Hello JSON giới hạn 64 KiB sau nhận; frame/message WS trước xác thực vẫn giữ
  trần giao thức 33.555.456 byte, không tuyên bố trần peak RAM tuyệt đối.
  Chi tiết và cách kiểm chứng: [SECURITY.md](SECURITY.md).

## Đã công bố v2.0.11

- Release [v2.0.11](https://github.com/assnssters/fmngweb/releases/tag/v2.0.11)
  đã công bố và đặt latest; tag giữ commit `8c3fd78`, không thay tag/release cũ.
  Đủ bốn binary Linux/Windows x64/ARM64 và bốn installer, không kèm dữ liệu thật.
- CI binary `51198900995` đạt cả sáu job: Rust/client checks, script build
  Windows chỉ có Rust, bốn target static; **25 test H.264 Rust trên từng target**,
  terminal Unicode/resize Windows x64/ARM64 và session agent x64 LocalSystem.
- CI installer `51198900881` đạt: Linux install/standalone/uninstall; MSI UI,
  install/repair/upgrade/uninstall/service trên Windows x64/ARM64.
- Đã tải và kiểm tra tám tài sản trước/sau công bố: digest SHA-256, kiến trúc,
  static-link, payload Linux/checksum và MSI ProductVersion `2.0.11`. ARM64
  Linux chạy thêm `--version` bằng QEMU tại máy x64, không gọi là native runtime.
- Chính binary musl x64 từ CI đã chạy standalone, native H.264 protocol/Quality
  và Chromium H.264 qua relay; reconnect **2.011 ms**. Debug `2.0.11` đã thay
  server phát triển cũ bằng cùng dữ liệu tạm; `/login` HTTP 200 tại cổng 28765.
- Lượt installer tự chạy sau công bố `51200940020` đã đạt cả năm job. Đã tải
  lại và xác minh tám tài sản cuối sau khi workflow thay MSI: digest, checksum
  payload Linux, phiên bản/kiến trúc/static-link đều đúng. Hoàn tất phát hành.

## Remote Desktop: encoder trong tiến trình, FPS góc màn và Quality — chuẩn bị v2.0.11

- H.264 CPU mặc định dùng `oxideav-h264 =0.2.1`, tắt default features: encoder
  thuần Rust trong tiến trình, nén I/P và QP thật, không wrapper C/C++/FFmpeg.
  `auto`/`cpu`/`rust` dùng native; `libx264` tường minh và GPU vẫn qua FFmpeg
  tùy chọn. Giữ lựa chọn `libx264` cũ thay vì tự đổi thành CPU Rust.
- Chuyển BGRA → I420 BT.601 limited bằng scratch tái sử dụng, lặp mép ảnh lẻ,
  giữ trần 8 MP/24 MiB và tối đa hai worker mỗi encoder. SPS level tính cả FPS
  và macroblock rate; WebCodecs nhận color space đã kiểm tra chặt. Preset Rust
  quy về effort 0–2 và báo tên thực; không hứa nhanh hơn libx264.
- `src/features/monitor/backend.rs`: H.264 chỉ tìm pixel RGB thay đổi đầu tiên,
  không tính bounding rectangle JPEG rồi bỏ đi. JPEG tái sử dụng cài đặt nén,
  giới hạn output và scratch đã khởi tạo qua các damage rectangle nhỏ/lớn.
  Giữ nguyên trần bộ đệm, slot capture và cửa sổ ACK.
- FPS nhỏ tùy chọn ở góc màn hình mặc định ẩn, lưu riêng trên trình duyệt;
  không tính frame nhận/đích FPS. Manual Quality tự tắt Fast, tạo IDR/session
  mới trên cùng socket khi mức chất lượng đổi, kể cả khi ảnh đứng yên.
- Kiểm chứng hợp nhất: formatting, diff whitespace và Clippy `-D warnings` đạt;
  **265 test Rust**, **368 test Node đạt, 2 skip**, build debug/standalone đạt.
  Chromium capture thật H.264 Rust và JPEG đạt cả trực tiếp/relay: pixel đúng,
  idle 6,25 giây không ngắt, FPS tùy chọn, Quality/scale/resolution trên cùng
  socket và reconnect đo được **2.007–2.018 ms**. Source smoke kiểm tra thêm
  mobile/ẩn tab/cleanup và WebCodecs color, không thay native integration.
- Native protocol/Quality smoke đạt trực tiếp và relay, không có child FFmpeg:
  I/P nén thật, IDR định kỳ giải mã độc lập, giữ ACK/slot và các alias. Cùng ảnh
  SCROLL: Q10/Q55/Q100 lần lượt **48.997/101.482/179.107 byte**; luma MSE
  **247,194/43,609/13,796**. Sau Fast, Q55 trở lại đúng 101.482 byte. Resize
  native 64→65→64, crop mép lẻ, giữ P-frame cùng cỡ và lỗi capture đều đạt.
- CI bổ sung chạy unit native H.264 trên cả bốn target, không chỉ cross-build.
  Chưa xác minh mọi GPU/capture Windows/Android thật. Native encode đồng bộ
  trên capture worker có giới hạn: timeout/disconnect không ngắt giữa một lần
  encode; trần output không phải trần peak RAM bên trong codec.
- Bản release musl x64 đã build, kiểm tra không có ELF interpreter/shared deps
  và chạy standalone, Chromium H.264 qua relay, shell backpressure qua relay.
  Cùng fixture SCROLL 640×480: Fast off/on đo được **7,5/11,4 update/giây**,
  p50 **117,5/75,5 ms**, p95 **166,5/107,8 ms**; đây là phép đo cả pipeline
  paint/capture/ACK trên máy thử, không phải FPS encoder hoặc cam kết 120 FPS.
- Đường FFmpeg/libx264 tùy chọn và resize JPEG lẻ cũng đã chạy đạt. Workflow
  đầu bị lỗi YAML do command kết thúc bằng `::`; đổi sang block scalar và
  parse lại toàn bộ workflow trước khi push bản sửa CI.
- Phiên bản dự kiến `2.0.11`; chưa công bố release. Các kiểm chứng v2.0.10 bên
  dưới không được coi là kết quả của mã đang phát triển này.

## Hoàn tất phát hành v2.0.10

- Commit `7d3fa4a` đã push `main` và phát hành `v2.0.10` với đủ bốn binary
  Linux/Windows x64/ARM64 cùng bốn installer tương ứng.
- CI binary `51187586353`, installer `51187926384` và installer tự chạy lại
  sau công bố `51189695586` đều đạt. Đã tải lại installer cuối, kiểm tra digest,
  checksum payload Linux, kiến trúc/static-link và phiên bản MSI; ARM64 Linux
  chỉ kiểm tra cấu trúc tại máy x64, không coi là runtime test.
- Binary Linux x64 thực đã qua standalone, Chromium desktop/mobile/IME và
  capture JPEG/H.264 trực tiếp/qua relay. Giữ nguyên draft/tag v2.0.9.

## Phát hiện khi kiểm tra phát hành Windows — chuẩn bị v2.0.10

- Chưa công bố release `v2.0.9`. CI kiểm tra lại chính binary của tag bằng
  harness có chẩn đoán (`51112450416`) xác nhận CMD đã dùng code page 65001,
  nhưng từ chối `terminal_home` dạng `\\?\C:\...`, coi đây là UNC và tự về
  `C:\Windows`. Đây là lỗi thư mục làm việc thật, không phải chỉ timeout test.
- Sửa đường dẫn khởi động shell Windows và nâng patch lên `2.0.10`; không
  ghi đè tag `v2.0.9` đã push. Giữ đầy đủ test Unicode/Telex/resize để CI
  xác nhận native Windows x64/ARM64 trước khi công bố.
- `src/features/shell/backend.rs`: bỏ tiền tố extended chỉ cho đường dẫn ổ
  đĩa CMD, giữ UTF-16 không mất dữ liệu và xác nhận vẫn là cùng thư mục.
  UNC/device thật được báo lỗi rõ ràng, không tự map ổ đĩa hoặc chạy nhầm
  thư mục. Custom COMSPEC không bị đổi đường dẫn.
- Test Windows chờ prompt thực thay vì dấu `>` trong OSC title, trả lời truy
  vấn ConPTY và kiểm tra riêng code page/cwd/Unicode/Telex/resize; log thất bại
  có VT escape và byte file tạm. So sánh cwd đã resolve để không nhầm alias 8.3.
- Kiểm tra cục bộ trước CI: 3 regression Rust CMD và 340 test Node đạt (2 skip);
  formatting, Windows GNU all-target check và build debug đạt. Debug 2.0.10
  đã chạy với cùng dữ liệu tạm, không thay dữ liệu thật. CI Windows còn chờ.
- CI `51116004424`: terminal Unicode/Telex/cwd/resize đã đạt trên Windows
  x64 và ARM64; cả bốn binary build/static-link đạt, nhưng smoke tái sử dụng
  session agent x64 thất bại. `src/session_launch.rs` gọi nhầm method COM
  `GetState` không tồn tại thay vì thuộc tính `State`, nên Task Scheduler agent
  luôn bị coi đã chết và bị thay bằng cổng mới. Sửa dùng `DISPATCH_PROPERTYGET`,
  giữ nguyên method dispatch, token và authenticated health. Thêm 3 regression
  cấu trúc; vẫn phải chạy lại native CI với binary mới trước khi công bố.

## Chuẩn bị phát hành v2.0.9 — 2026-12-22

- Theo yêu cầu phát hành mới sau lượt sửa: tăng phiên bản lên `2.0.9`, không
  thay thế tag `v2.0.8`. Bao gồm các bản sửa Remote Desktop/reconnect 2 giây,
  relay, codec và terminal đã ghi bên dưới; giữ nguyên dữ liệu người dùng.
- Bản phân phối dự kiến gồm bốn installer Linux/Windows x64/ARM64 và bốn
  binary tĩnh tương ứng, lấy từ CI của đúng commit/tag; không tải source,
  cấu hình thật, mật khẩu, ID client hoặc cache lên tài sản phát hành.
- CI/phát hành đang được thực hiện; chưa coi artifact hoặc runtime của các
  target là đã kiểm chứng chỉ từ các test cục bộ của lượt sửa trước.
- Tag `v2.0.9` trỏ đến `baa7fd9`; CI installer `51108779598` đã đạt cả bốn
  target (gồm MSI install/repair/upgrade/uninstall/service smoke). Release
  tiếp tục ở nháp vì test terminal Windows trong CI binary chưa đạt.
- Binary Linux x64 musl tải từ chính CI của tag đã qua standalone và Chromium
  capture thật qua relay; reconnect 2,015 giây. Đã kiểm tra cả bốn artifact chỉ
  chứa executable đúng kiến trúc; Linux không có ELF interpreter/shared deps.
- CI binary có thêm đầu vào `artifact_run_id` để kiểm tra lại đúng byte binary
  từ run cũ khi chỉ sửa harness test/CI/docs. Guard bắt buộc mã ứng dụng,
  tài nguyên nhúng và Cargo/build script không thay đổi; không cần dời tag.

## Sửa Remote Desktop không vào được, reconnect 2 giây — 2026-12-22

- `src/windows_agent.rs`, `src/features/monitor/backend.rs`: sửa sai cổng khi
  tái sử dụng session agent Windows. Trước đây mỗi request chọn một cổng mới,
  nhưng launcher giữ process cũ và không trả lại cổng đang lắng nghe. Health
  check/proxy vì vậy trỏ vào cổng trống; agent được prewarm cũng có thể làm
  hỏng ngay lần kết nối đầu. Agent nay lưu và trả đúng cổng cho cả nhánh khởi
  chạy trực tiếp và Task Scheduler, không khởi động lại process đang phục vụ.
- Thêm regression health có xác thực trên loopback cho ba request liên tiếp
  dùng lại endpoint. Smoke session-agent Windows thật cũng buộc lần gọi thứ
  hai đề xuất cổng khác nhưng phải nhận lại cổng ban đầu và HTTP 204.
- `src/features/monitor/monitor.html`: reconnect luồng hình và luồng input
  đều chờ cố định **2.000 ms**, kể cả lỗi decoder/fallback H.264; bỏ nhánh
  retry 150 ms. Không rút timeout bắt tay/giải mã xuống 2 giây làm đứt mạng chậm.
- Test client kiểm tra cùng thời gian chờ cho mất mạng, frame sai, giải mã
  thất bại và input; callback reconnect cũ không thay phiên mới khi đổi màn hình.
- `src/relay.rs`: trần giải mã tunnel cũ 16 MiB âm thầm bỏ gói desktop hợp lệ
  lớn hơn giới hạn này. Tách trần payload WebSocket 24 MiB và phần dư cho
  envelope/base64 JSON; giữ HTTP legacy ở 16 MiB, không bỏ giới hạn bộ đệm
  hoặc cửa sổ ACK. Reconnect kết nối outbound đến relay cũng chờ 2 giây.
  Regression kiểm tra biên kích thước cùng handshake/frame/ACK desktop thật.
- `tests/remote_connection_browser_smoke.cjs`: chạy Chromium, Xvfb riêng và
  binary nhúng trong thư mục trống; đăng nhập cookie thật, không giả WebSocket,
  discovery hay renderer. Xác nhận pixel JPEG xanh lá → xanh dương, desktop
  idle 6,25 giây không mất kết nối, đổi scale/resolution trên cùng socket và
  frame đầu mới sau khi ngắt/kết nối lại. Tách timeout chuẩn bị mật khẩu debug
  khỏi giới hạn thời gian kiểm tra kết nối để không báo nhầm trên máy build bận.
- Kiểm chứng cuối trên cây hợp nhất:
  - Formatting, `git diff --check`, clippy `--all-targets --locked -D warnings`
    đạt; `cargo test --locked`: **242 đạt**; Node: **337 đạt, 2 bỏ qua nền tảng**.
  - `cargo build --locked` đạt. Chromium với capture thật đạt trực tiếp và qua
    relay; lượt cuối đo reconnect **2.013/2.015 ms**, đều hiển thị frame mới.
  - `remote_controls_browser_smoke`, `standalone_smoke`, shell backpressure
    qua relay đạt; 2 MiB replay không mất, Ctrl+C và viewer khác vẫn phản hồi.
  - Windows GNU `cargo check --all-targets --locked` đạt với hai cảnh báo
    dead-code ở helper test file manager không liên quan. Chưa chạy runtime
    Windows thật; chưa xác nhận capture/GPU trên máy Windows của người dùng.
  - Đã thay server debug cũ bằng binary mới, giữ nguyên `--root` tạm;
    `http://127.0.0.1:28765/login` trả HTTP 200. Không đổi dữ liệu thật, không
    build release, commit, push hoặc đổi tag.

## Sửa relay bị ngắt/lag, shell Windows và khôi phục codec — 2026-12-22

- Giữ phiên bản `2.0.8`; không commit, push, đổi tag hay phát hành trong lượt
  sửa này. Khôi phục JPEG/TurboJPEG, chụp GPU và H.264 FFmpeg tuỳ chọn từ nền
  trước thử nghiệm BGRA thô; giữ giao diện, dữ liệu và bộ chọn codec/encoder/
  preset/Fast. Không truyền BGRA thô thay cho codec.
- `src/relay.rs`: giữ nguyên kiểu WebSocket text/binary. WMB1 chỉ dùng trên
  đường multiplex nội bộ, không nhận diện/gỡ nhầm dữ liệu của trình duyệt.
  Bỏ stop-and-wait một message; cửa sổ đầu ra tối đa 8 message/512 KiB, cho
  phép một message vượt ngân sách byte rồi chờ ACK. Bổ sung thương lượng và
  ACK `ws_input_flow_control` cho chiều đầu vào với cùng giới hạn, tránh hàng
  đợi 8 gói bị tràn khi renderer gửi dồn ACK. Peer cũ không hỗ trợ vẫn dùng
  giao thức cũ. Cờ theo từng `ws_open` xử lý race trước `hello_ack`.
- Tái hiện và sửa giới hạn ghi WebSocket chỉ 512 KiB khiến message 1 MiB
  hợp lệ làm đóng tunnel. Trần ghi nay đủ một message trong giới hạn giao
  thức cộng buffer/header; không cấp trước toàn bộ dung lượng này. Regression
  kiểm tra message lớn và burst 256 message text/binary giữ nguyên thứ tự.
- `src/features/shell/{backend.rs,shell.html}`: CMD tự dùng code page UTF-8;
  gửi thông tin ConPTY/build Windows để xterm resize/reflow đúng, không đoán
  theo OS trình duyệt. Bỏ WMB1 phía browser, ACK theo byte UTF-8 gốc sau khi
  parse và gom callback trong cùng lượt parser thành một ACK; callback/socket
  cũ không được xác nhận cho phiên mới. Test xterm tái hiện cursor lệch khi
  tăng số hàng trước sửa. Thêm `tests/shell_windows_smoke.cjs` và bước chạy
  Windows thật trong workflow; bước CI này chưa được chạy trong lượt hiện tại.
- `src/features/monitor/{backend.rs,remote_h264.rs,monitor.html}`: phục hồi
  decoder H.264 WebCodecs protocol 1, giới hạn queue, cleanup và fallback JPEG
  có thông báo. Preset được ánh xạ hợp lệ theo CPU/NVENC/QSV/AMF; preset đổi
  thực sự sẽ tạo lại encoder, metadata báo preset hiệu lực. Sửa trần buffer
  proxy Windows để không panic vì max-write bằng write-buffer.
- `src/config.rs` và API `/api/rdp/settings`: lưu/đọc đủ codec, encoder, preset,
  Fast; không còn báo lưu thành công nhưng bỏ qua các trường đó. Giữ input
  permission và cấu hình ngoài phần được sửa. Client bỏ đường helper cũ lọc
  mất codec, giữ lựa chọn hợp lệ trong localStorage; trường chưa lưu dùng giá
  trị máy chủ. H.264 vẫn cần thương lượng riêng trên mỗi kết nối. Fast là mục
  tiêu cấu hình, không phải cam kết 120 FPS.
- Kiểm chứng cục bộ trên cây đã hợp nhất:
  - `cargo fmt --all -- --check`, clippy `--all-targets --locked -D warnings`;
    `cargo test --locked`: **240 đạt**; Node: **336 đạt, 2 bỏ qua theo nền tảng**.
  - `cargo build --locked`; `browser_smoke`, `standalone_smoke`, `relay_smoke`,
    `remote_browser_smoke`, `remote_controls_browser_smoke` đạt trên Chromium.
  - `SHELL_FLOW_RELAY=1`: 2 MiB output không mất qua relay sau parser stall,
    Ctrl+C vẫn phản hồi, một viewer ngừng ACK không làm đứng viewer còn lại.
  - JPEG X11 qua relay: vùng thay đổi, idle, cửa sổ 2/1/8/2, resize và ảnh mới
    sau ACK đạt. H.264 CPU thực (FFmpeg/libx264) đạt trực tiếp và qua relay:
    giải mã pixel, delta/IDR, SPS/PPS, timestamp, đổi preset, fallback và thu
    hồi encoder/permit sau ngắt kết nối; lượt cuối qua relay dùng binary mới.
  - `cargo check --all-targets --locked --target x86_64-pc-windows-gnu` đạt,
    có hai cảnh báo dead-code ở helper test file manager không được sửa.
    Đây **không phải** kiểm chứng runtime Windows/MSVC/ARM64.
  - Bản debug mới đã thay server của lượt này bằng cùng dữ liệu tạm và chạy
    tại `http://127.0.0.1:28765`; `/login` trả HTTP 200. Không đổi dữ liệu thật.
- Còn lại: thử shell trên Windows thật, GPU encoder/capture phần cứng và mạng
  thực tế. Chưa có bằng chứng đã hết mọi lag trên máy người dùng. Khi triển
  khai cần cập nhật cả relay lẫn manager/client để sửa lỗi kiểu message của
  relay cũ; không thể sửa relay cũ chỉ bằng đổi trình duyệt.

## Phát hành v2.0.5 — 2026-12-21

- Build và phát hành đầy đủ 8 file trên release `v2.0.5`:
  - Installer CI tự build: `winmng-2.0.5-linux-x64.sh`, `winmng-2.0.5-linux-arm64.sh`,
    `winmng-2.0.5-windows-x64.msi`, `winmng-2.0.5-windows-arm64.msi`.
  - Binary tĩnh từ artifact CI `Build static binaries` (tag v2.0.5):
    `winmng-linux-x64-musl-static`, `winmng-linux-arm64-musl-static`,
    `winmng-windows-x64-crt-static.exe`, `winmng-windows-arm64-crt-static.exe`.

## Bảo mật relay và giảm lag trên mạng yếu — 2026-12-21

- Lỗ hổng auth trên relay (cấp cao): `proxy_http` và `browser_upgrade` trên
  relay (cổng 8766) trước đây chỉ kiểm tra `same_origin` và máy online, không
  yêu cầu session đăng nhập. Attacker biết `client_id` của máy online có thể
  truy cập shell/rdp qua relay mà không cần login manager chính.
  - `src/relay.rs`: thêm `access_token` vào `Relay`. Khi thiết lập, `proxy_http`
    và `browser_upgrade` yêu cầu header `Authorization: Bearer <token>` hoặc
    query `?token=<token>`. Mặc định là `None` → hành vi không đổi (tương thích
    client cũ).
- Giảm lag trên mạng yếu (400-500 ms RTT):
  - `src/features/monitor/backend.rs`: `FRAME_STALL_TIMEOUT` 30s → 5s (khôi
    phục nhanh khi frame kẹt); `FRAME_ACK_WINDOW` 2 → 8 (nhiều frame in flight,
    FPS desktop cao hơn); `proxy_socket write_buffer_size` 32 KiB → 128 KiB.
  - `src/relay.rs`: `RECONNECT_WAIT` 12s → 5s (kết nối lại nhanh hơn sau mất
    mạng). `websocket_config()`, `control_upgrade`, `browser_upgrade`: WebSocket
    read/write buffer 16 KiB → 256 KiB, thêm `max_write_buffer_size` 512 KiB
    (cho nhiều dữ liệu in flight trên RTT cao). `browser_tunnel` mpsc channel
    8 → 32. Thêm dependency `url` để parse query parameter access token.
- Kiểm chứng: `cargo build --locked`, 225 test Rust, `cargo fmt`, clippy
  `-D warnings` đều pass.

## Phát hành v2.0.4 — 2026-12-21

- Giảm lag terminal và remote desktop qua relay trên mạng yếu (400-500 ms RTT):
  - `src/relay.rs`: khi `binary_ws` bật, đầu ra terminal (text thuần từ local shell WS) được gửi dưới dạng khung nhị phân WMB1 (magic "WMB1" + độ dài id + id + payload) thay vì bọc trong JSON `ws_data` (~100+ byte overhead JSON/base64). Kích thước gói gần bằng dữ liệu thực. Khi `binary_ws` tắt giữ nguyên JSON (tương thích client cũ).
  - `src/features/shell/shell.html`: trình duyệt nhận diện khung WMB1, tách payload làm đầu ra terminal; gửi đầu vào terminal dưới dạng khung WMB1 khi kết nối qua relay (`/wsp/` hoặc `/winmng/`), giữ `ws.send(text)` khi kết nối trực tiếp.
- Build và phát hành đầy đủ 8 file trên release `v2.0.4`:
  - Installer CI tự build: `winmng-2.0.4-linux-x64.sh`, `winmng-2.0.4-linux-arm64.sh`,
    `winmng-2.0.4-windows-x64.msi`, `winmng-2.0.4-windows-arm64.msi`.
  - Binary tĩnh từ artifact CI `Build static binaries` (tag v2.0.4):
    `winmng-linux-x64-musl-static`, `winmng-linux-arm64-musl-static`,
    `winmng-windows-x64-crt-static.exe`, `winmng-windows-arm64-crt-static.exe`.

## Kiểm tra bảo mật WebSocket và remote desktop — 2026-12-21

- Kiểm tra tất cả route WebSocket và HTTP proxy trên manager chính (cổng 8765) và relay (cổng 8766): `src/auth.rs`, `src/relay.rs`, `src/main.rs`, `src/features/shell/backend.rs`, `src/features/files/backend.rs`, `src/features/monitor/backend.rs`, `src/features/dashboard/backend.rs`.
- Kết quả: trên manager chính, TẤT CẢ route WebSocket (`/ws/shell`, `/ws/rdp`, `/ws/rdp/input`, `/ws/metrics`) đều yêu cầu authentication cookie `winmng_session` qua middleware `auth::guard` (`src/main.rs` router dòng 307-318, `src/auth.rs` `guard` dòng 175-206). Integration test (`src/main.rs` 1830-1868) xác nhận GET các route `/ws/*` trả về `401 UNAUTHORIZED` trước khi đăng nhập; không tìm thấy lỗi unauthenticated access trên manager chính.
- Qua relay, các route proxy HTTP `/winmng/{id}/web/*` (`src/relay.rs` `proxy_http` dòng 1107, route đăng ký 570-572) và WebSocket tunnel `/winmng/{id}/wsp/ws/*` (`browser_upgrade` dòng 1276, route đăng ký 573, cho phép shell/metrics/rdp/rdp/input/modules/qemu) **KHÔNG yêu cầu auth session manager** — chỉ kiểm tra `same_origin` và client online. `same_origin` ở cả `src/auth.rs` (dòng 163-174) và `src/relay.rs` (dòng 539-547) trả về `true` khi thiếu header `Origin`, nên client non-browser có thể bypass. Attacker biết `client_id` của máy online trên relay có thể kết nối trực tiếp đến PTY shell hoặc điều khiển desktop từ xa mà không cần đăng nhập manager. Đây là thiết kế relay (proxy đến agent, khác state manager; relay không chứa `AuthState` manager), nên không sửa code relay trong lượt này để tránh phá vỡ tính năng. Khuyến nghị: tighten `same_origin` (không chấp nhận missing `Origin`) hoặc bổ sung session vào relay nếu muốn auth cho các route này.
- `proxy_socket` (`src/features/monitor/backend.rs` dòng 947) không phải route trực tiếp từ client; được gọi từ `rdp`/`rdp_input` của manager (đã qua `auth::guard`) và xác thực đến agent qua token ngẫu nhiên (`X-Winmng-Agent-Token`), không rò rỉ session.
- Không thay đổi code, không commit, không build release (chỉ kiểm tra code và báo cáo findings).

## Gửi terminal qua relay dưới dạng khung nhị phân WMB1 thay vì JSON ws_data — 2026-12-21

- `src/relay.rs` (`forward_websocket`): khi `binary_ws` bật và nhận `ClientMessage::Text(t)` từ local shell WS (đầu ra terminal), gửi khung nhị phân WMB1 (`encode_binary_frame(key, t.as_bytes())`: magic "WMB1" + 1 byte độ dài id + id + payload) thay vì bọc trong JSON `{"type":"ws_data","kind":"text","text":...}`. Loại bỏ overhead JSON/base64 (~100+ bytes), giữ kích thước gói gần bằng dữ liệu thực, giảm lag trên mạng yếu (400-500 ms RTT). Khi `binary_ws` tắt giữ nguyên JSON ws_data (tương thích client cũ). Áp dụng cho đầu ra terminal (local shell → relay → trình duyệt).
- `src/relay.rs` (`browser_tunnel`): khi trình duyệt gửi binary (payload thô hoặc đã khung WMB1) lên relay socket và `binary_ws` bật, lấy payload rồi đóng gói lại dưới `tunnel_id` của khe nối trước khi_forward qua `live.tx` (tránh gói kép WMB1); khung nhị phân được forward thẳng xuống máy đích, không encode_browser_message sang JSON. Giữ nguyên xử lý control/text qua `encode_browser_message`.
- `src/features/shell/shell.html`: `ws.onmessage` thêm nhận diện khung WMB1 (4 byte "WMB1" + độ dài id + id + payload), tách payload làm đầu ra terminal (`writeTerminalOutput` + ack flow-control). `sendTerminalData`: khi kết nối qua relay (URL chứa `/wsp/` hoặc pathname bắt đầu `/winmng/`) và `ws.readyState === OPEN`, gửi dữ liệu đầu vào dưới dạng khung WMB1 (`new Uint8Array` với header WMB1 + id duy nhất mỗi khung + payload) thay vì `ws.send(text)`; kết nối trực tiếp giữ nguyên `ws.send(text)`.
- Kiểm chứng cục bộ: `cargo fmt --all -- --check`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked` (225 đạt), `node tests/relay_smoke.cjs ./target/debug/winmng`, `node tests/shell_backpressure_smoke.cjs ./target/debug/winmng`, `node tests/standalone_smoke.cjs ./target/debug/winmng` đều đạt; binary debug chạy với `--root` tạm, `/login` 200, `/` 303. Không build release (chỉ khi yêu cầu phân phối).
- Giới hạn: relay hiện gỡ khung WMB1 trước khi đưa về trình duyệt, nên trình duyệt nhận payload nhị thô (đường text fallthrough vẫn hoạt động); nhận diện WMB1 ở `ws.onmessage` giữ nguyên để tương thích khi khung WMB1 đến trực tiếp. Không thêm module ví dụ vào bản phát hành.

## Sửa dò relay trên Termux / mạng yếu — 2026-12-21

- `winmng --add-relay <host>` thất bại trên Termux trong khi curl vẫn truy cập
  được relay (ví dụ `fasttk.onrender.com`). Nguyên nhân nghi ngờ: `reqwest`
  (rustls + webpki-roots, không dùng kho CA hệ thống như curl) gửi
  User-Agent mặc định bị edge/WAF (Render) chặn, kết nối TLS chậm hơn 3 giây
  timeout trên mạng yếu, và bản dò luôn bắt đầu bằng cổng đóng (8766/80) thay
  vì scheme mà người dùng đã viết.
- `src/main.rs` (`probe_client`): thiết lập User-Agent giống trình duyệt, tăng
  timeout kết nối và timeout tổng từ 3s lên 10s, giữ `danger_accept_invalid_certs`
  (chấp nhận chứng chỉ tự triển khai; không ép system-native-certs vì rustls
  trên Termux dùng webpki-roots đã có trong Cargo.toml).
- `src/main.rs` (`add_relay`): nếu người dùng ghi rõ scheme (ví dụ
  `https://host`), ưu tiên dò cổng mặc định của scheme đó trước, sau đó mới thử
  các cổng còn lại; vẫn lưu URL chuẩn hoá của endpoint thật đã trả lời (bỏ
  `:80`/`:443` thừa) — với `https://fasttk.onrender.com` lưu
  `https://fasttk.onrender.com`.
- Kiểm chứng cục bộ: `cargo build --locked`, `--add-relay https://fasttk.onrender.com`
  thành công và lưu `https://fasttk.onrender.com` vào `relay.servers`;
  `--add-relay fasttk.onrender.com` dò qua các cổng và lưu endpoint đã trả lời;
  `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`,
  `cargo test --locked` (225 đạt); binary debug chạy với `--root` tạm, `/login`
  200, `/` 303.

## Phát hành v2.0.3 — 2026-12-21

- Sửa lỗi cài đặt và kết nối trên Termux:
  - Installer Linux (`installer/linux/install.sh.in`): xoá giới hạn "mật khẩu ít nhất 8 ký tự", đổi prompt thành `Admin password (empty to skip):`. Backend Rust đã không enforce độ dài tối thiểu.
  - `src/main.rs`: `--add-relay` ưu tiên scheme người dùng ghi (ví dụ `https://` → cổng 443 trước), `User-Agent` giống trình duyệt, timeout tăng 3s → 10s để tránh bị WRF/WAF chặn và lỗi mạng yếu. `curl` OK nhưng `--add-relay` thất bại đã được khắc phục (kể cả relay `fasttk.onrender.com`).
- Build và phát hành đầy đủ 8 file trên release `v2.0.3`:
  - Installer CI tự build: `winmng-2.0.3-linux-x64.sh`, `winmng-2.0.3-linux-arm64.sh`,
    `winmng-2.0.3-windows-x64.msi`, `winmng-2.0.3-windows-arm64.msi`.
  - Binary tĩnh từ artifact CI `Build static binaries` (tag v2.0.3):
    `winmng-linux-x64-musl-static`, `winmng-linux-arm64-musl-static`,
    `winmng-windows-x64-crt-static.exe`, `winmng-windows-arm64-crt-static.exe`.

## Phát hành v2.0.2 — 2026-12-21

- Build và phát hành đầy đủ 8 file trên release `v2.0.2`:
  - Installer CI tự build: `winmng-2.0.2-linux-x64.sh`, `winmng-2.0.2-linux-arm64.sh`,
    `winmng-2.0.2-windows-x64.msi`, `winmng-2.0.2-windows-arm64.msi`.
  - Binary tĩnh từ artifact CI `Build static binaries` (tag v2.0.2):
    `winmng-linux-x64-musl-static`, `winmng-linux-arm64-musl-static`,
    `winmng-windows-x64-crt-static.exe`, `winmng-windows-arm64-crt-static.exe`.
- Chỉ workflow `Native Rust client` thất bại trên tag; lỗi đã có từ trước (các
  lần chạy trên `main` cũng đỏ), không ảnh hưởng artifacts trên release.

## Bỏ giới hạn 8 ký tự mật khẩu ở installer Linux — 2026-12-21

- `installer/linux/install.sh.in`: xoá kiểm tra `${#first} -lt 8` trong `read_secret()` và đổi prompt thành `Admin password (empty to skip):`; cập nhật comment trong `apply_password()` vì backend (`save_password_once`/`save_password`) đã không enforce 8 ký tự (chỉ từ chối rỗng ở thiết lập lần đầu, giữ giới hạn trên 4096 byte). `--reg-pass-once-file`/`--setpass` nhận mật khẩu ngắn/rỗng.
- Cài binary vẫn dùng `chmod 0755` (`install.sh.in` và `package.sh`); `pass.hash` tạo bằng `save_password` (mode 0o600, atomic temp+rename). Lỗi `Permission denied (os error 13)` trên Termux là do mount `noexec`/môi trường, không phải do mode file hay Rust, nên không sửa được bằng code — khuyên cài vào thư mục cho phép exec hoặc chạy binary trực tiếp.
- Kiểm chứng: `cargo build --locked`, `cargo test --locked` (225 đạt), chạy `target/debug/winmng --root /tmp/opencode/termux-root`: `/login` 200, `/` 303; `--setpass` chấp nhận mật khẩu 3 ký tự.

## Terminal mượt trên mạng chậm và kênh điều khiển remote desktop — 2026-12-21

- Terminal (`src/features/shell/backend.rs`): cửa sổ output có xác nhận tăng
  64 KiB → 512 KiB và ring broadcast 32 → 64. Cửa sổ nhỏ biến RTT thành tốc
  độ (64 KiB mỗi vòng ack); đo với 400 ms RTT trên loopback: 256 KiB xuất
  giảm từ ~3.4 s xuống ~1.85 s, và ack không còn bị mất do ring tràn.
  Kiểm chứng `tests/shell_backpressure_smoke.cjs` (cập nhật giới hạn theo cửa
  sổ mới), `cargo test`, 311 test Node.
- Remote desktop (`src/features/monitor/monitor.html`): hạn chờ bắt tay kênh
  input WebSocket 12 s → 30 s trên đường chậm; khi hết hạn socket đóng và thử
  lại thay vì để input rơi về HTTP từng thao tác một vòng RTT.
- Không tái hiện được vòng "reload xong hiển thị tiếp" trên Linux sau
  nhiều lượt với 400 ms RTT: luồng hình không có nhánh nạp lại trang lặp, và
  `remote_browser_smoke` đạt ở 80 ms RTT. Nếu còn gặp, cần log console của
  trình duyệt hoặc ảnh quay màn hình lúc lỗi.

## Chạy ngầm, mật khẩu không giới hạn, MSI gọn hơn và làm mượt giao diện — 2026-12-21- `-b`/`--background` (`src/main.rs`): chạy lại chính binary với marker
  `WINMNG_BACKGROUND_CHILD`, tách phiên (Unix `setsid`, Windows
  `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`), stdin = null, stdout/stderr
  ghi vào `<root>/winmng.log`. Lệnh trả prompt ngay, không in gì, và process
  sống tiếp khi đóng terminal (kiểm chứng: `ppid=1`, session riêng, không tty,
  `/login` → 200 sau khi shell khởi chạy đã thoát).
- Mật khẩu không còn giới hạn tối thiểu (`src/auth.rs`, `src/ui/login.html`,
  `src/ui/public.js`): thiết lập lần đầu chỉ từ chối mật khẩu rỗng; `--setpass`
  và `--reg-pass-once-file` nhận cả mật khẩu rỗng (xoá mật khẩu) và ngắn; chỉ
  giữ giới hạn trên 4096 byte cho đầu vào hash. Trang đăng nhập bỏ `minlength`
  và câu "ít nhất 8 ký tự".
- MSI Windows (`installer/windows/*.wxs`, smoke scripts): sửa lỗi "A program
  run as part of the setup did not finish as expected" — các action deferred
  không còn dùng `FileRef="ServiceExe"` (component có điều kiện) mà là action
  kiểu 34; service do `ServiceControl` quản lý (`Stop="both"` trước khi thay
  file, `Start="install"`, `Stop/Remove="uninstall"`); bỏ action start service
  và add/remove relay thủ công; thêm relay không làm hỏng cài đặt. Trang cài
  đặt có nhãn `Password` và ô `Confirm Password` ngay dưới (không giới hạn độ
  dài, không lưu/log xác nhận, lệch nhau thì hiện modal và giữ dialog); bỏ hai
  lựa chọn add/remove relay, chỉ thêm relay.
- Giao diện: câu tiếng Việt tự nhiên hơn ở `public.js`, dashboard, monitor,
  shell, relay và modules/settings (giữ nguyên chuỗi tiếng Anh và key); relay
  sửa dark mode (badge/tag/notice dùng biến CSS, `color-scheme`), focus ring,
  khoảng cách gọn và lỗi hiển thị thẻ `<span>` trong `relay.setupIpOnly`.
- File manager (`src/features/files/file_manager.html`): chọn nhiều tệp từ
  kết quả tìm kiếm dùng đúng `path` của từng mục; lưu khi nội dung không đổi
  không ghi lại tệp.
- Modules/settings: danh sách module phân biệt đang tải / rỗng / lỗi; gợi ý
  tải lại trang sau khi đổi ngôn ngữ.
- Kiểm chứng cục bộ: `cargo fmt --check`, `cargo clippy -D warnings`,
  `cargo test` 224 đạt, `node --test tests/*.test.cjs` 311 đạt (2 skip),
  binary debug chạy tại `http://127.0.0.1:8795` (`/login` 200, `/` 303) với
  dữ liệu tạm. MSI thật vẫn chỉ kiểm chứng được trên Windows CI
  (`Build installers`), chưa chạy lại sau thay đổi này.

## Sửa smoke MSI Windows cho tới khi CI xanh — 2026-12-21

- `installer/windows_ui_smoke.ps1`: MSI vẽ `PathEdit` dưới lớp `RichEdit20W`
  (không phải `Edit`) và tạo control trong lúc dialog đang mở, nên smoke giờ
  liệt kê cả hai lớp, chờ tới khi ô đường dẫn xuất hiện, và bỏ qua ô bị mask
  (`ES_PASSWORD`) khi chọn ô đường dẫn; hộp chọn thư mục dùng cùng cách.
- `installer/windows/Product.wxs`: một lựa chọn PATH đã lưu là `0` từng bị
  thay bằng mặc định `1` khi repair (`NOT ADDTOPATH` đúng cả với chuỗi "0"),
  làm guard từ chối repair hợp lệ. Thêm action `DefaultPathChoiceZero`; guard
  và các bước restore relay chạy sau nó.
- `installer/windows_smoke.ps1`: bước "repair với lựa chọn bị đổi" dùng
  `msiexec /i REINSTALL=ALL REINSTALLMODE=amus` thay cho `/fa`, vì `/f` bỏ qua
  mọi property trên dòng lệnh (theo tài liệu Microsoft) nên guard không nhận
  được giá trị mới; in lệnh msiexec và trạng thái liên quan khi một bước lỗi,
  giữ log lỗi trong artifact.
- Kiểm chứng: `Build installers` run 50669972860 đạt cả 4 target (Linux
  x64/arm64, Windows x64/arm64), gồm MSI UI smoke, cài/repair/nâng cấp/gỡ/
  service/mật khẩu/relay trên Windows thật.

## Relay sau proxy HTTPS: không còn "HTTP error: 400/301" khi kết nối — 2026-12-21

- Nguyên nhân: relay sau proxy chỉ-HTTPS (HF Space, hay cổng 443) trả lời
  HTTP thường bằng chuyển hướng/400, làm hỏng bắt tay WebSocket; trước đây chỉ
  scheme `https` mới được nâng lên `wss`, còn `http://host` (không cổng) luôn
  dùng `ws://…:80`.
- `src/relay.rs`: `control_url` dùng `wss` khi URL là https/wss hoặc cổng 443;
  khi bắt tay bị từ chối bằng HTTP status, `start_client_with_token` thử ngay
  scheme còn lại một lần (`alternate_scheme` chuyển ws↔wss và bỏ cổng tường
  minh để về 80/443) và giữ scheme đã kết nối được.
- `src/main.rs`: `--add-relay` lưu URL đã chuẩn hoá của endpoint trả lời thật
  (bỏ `:80`/`:443` thừa) thay vì URL dò có cổng tường minh.
- Kiểm chứng với relay thật `ductri2000-apifcomp.hf.space`: trước khi sửa
  lặp lại `HTTP error: 400 Bad Request`; sau khi sửa chỉ một lần log `301`
  rồi kết nối TLS, `/api/clients` báo máy `online: true`. Test Rust cho
  `control_url`/`alternate_scheme`, `cargo fmt`, clippy `-D warnings`,
  225 test Rust và 311 test Node đạt.

## Sửa gỡ relay và smoke MSI tới khi Windows CI xanh lần nữa — 2026-12-21

- `installer/windows/Product.wxs`: `RemoveRelayOnUninstall` bị xếp sau
  `InstallFinalize` (msiexec báo lỗi 2762 "Unable to schedule operation",
  người dùng thấy "A program run as part of the setup did not finish as
  expected") làm hỏng cả bước gỡ cài đặt. Neo chuỗi bằng
  `Before="RemoveFiles"` (WiX không cho dùng `After` cùng `Before`), nên
  action chạy trong khoảng `InstallInitialize`–`InstallFinalize` và trước khi
  `winmng.exe` bị xoá.
- `installer/windows_ui_smoke.ps1`: MSI không chép giá trị gõ vào ô edit thành
  property (cả `WM_SETTEXT` + `EN_CHANGE` lẫn `WM_CHAR`), và property mật
  khẩu bị ẩn nên log không chứng minh được. UI smoke chỉ còn kiểm tra điều
  chứng minh được: dialog có ô `Password`/`Confirm Password` và ô đường dẫn
  (kể cả đường dẫn Unicode và hộp chọn thư mục), 16 tổ hợp checkbox và 4 lựa
  chọn được khôi phục. Mật khẩu dài 400 ký tự + relay + repair + gỡ được kiểm
  trong smoke cài đặt thật.
- `installer/windows_smoke.ps1`: so `relay.servers` trong JSON thay vì tìm
  chuỗi IP trong toàn bộ `config.json` (file luôn chứa host `127.0.0.1` nên
  phép so cũ luôn sai khi gỡ và không chứng minh gì khi thêm); đọc mục `relay`
  tuỳ chọn an toàn với `Set-StrictMode`; bước kiểm tra giữ dữ liệu người dùng
  so từng thiết lập thay vì từng byte vì thêm/gỡ relay khiến app ghi lại và
  chuẩn hoá `config.json`; gỡ fixture nâng cấp (bản mới hơn) trước ma trận
  lựa chọn để `LaunchConditions` không từ chối bản MSI gốc.
- `tests/windows_installer.test.cjs`: mọi deferred action phải được neo trong
  đoạn thực thi (không nằm sau `InstallFinalize`).
- Kiểm chứng: `Build installers` run 50713006102 đạt cả 4 target (Linux
  x64/arm64, Windows x64/arm64).


## Installer Windows/Linux có cấu hình, uninstall và CI publish — 2026-12-20

- `winmng --version` (và `-V`) in phiên bản; `--add-path` đưa thư mục binary
  lên đầu `PATH` của server để phiên terminal mở được `winmng` (dùng cho script
  cài đặt Linux).
- MSI Windows (`installer/windows/Product.wxs`, `UI.wxs`, `build.ps1`): trang
  cài đặt có mật khẩu admin (tuỳ chọn, tối thiểu 8 ký tự), relay thêm/gỡ và
  hiện phiên bản; lựa chọn relay lưu vào registry để repair/upgrade dùng lại;
  các action deferred không mạo danh chạy `winmng.exe --root <DATADIR>. --setpass`
  và `--add-relay`/`--remove-relay` sau khi cài file và trước khi start service;
  uninstall gỡ relay do MSI thêm nhưng giữ dữ liệu; dialog Maintenance có
  Repair/Uninstall và hiện bản đã cài. Mật khẩu không bị ghi log hay lưu lại.
- Installer Linux (`installer/linux/install.sh.in`): thêm `--setpass`,
  `--relay/--server`, `--no-setup`, `--path`, `--version`, `--uninstall`,
  `--purge`, `--quiet`, `--data-dir`; cài vào `$PREFIX/bin` (`--prefix` >
  `$PREFIX` > `/usr/local` khi root hoặc `~/.local`); sai kiến trúc (file x64
  trên arm64) bị từ chối trước khi cài; dừng `winmng` đang chạy trước khi thay
  binary và chạy lại với đúng tham số cũ; `--uninstall` giữ dữ liệu (trừ
  `--purge`), gỡ luôn khối PATH do installer thêm; hỏi mật khẩu (ẩn) và relay
  khi chạy tương tác.
- `install-service.ps1`/`uninstall-service.ps1`: không cài trùng service, dừng
  và thay binary sạch, nhận thêm `-Password`/`-Relay`, uninstall gỡ relay và
  không xoá dữ liệu. README Windows viết lại, thêm README Linux.
- CI (`.github/workflows/installers.yml`): chạy khi push tag `v*` hoặc publish
  release, tự upload installer lên release, chụp log từng bước smoke MSI (và
  upload log msiexec khi lỗi), ghi version/size/sha256 vào job summary.
- Kiểm chứng cục bộ: fmt/Clippy sạch, 222 test Rust đạt, Node 308 test (306
  đạt, 2 skip có sẵn), `linux_installer` + `windows_installer` 30/30,
  `standalone_smoke` và `files_api_smoke` 15/15 đạt. MSI chỉ kiểm được phần
  authoring (XML, pwsh parse, wixlib) trên Linux; smoke cài/gỡ/nâng cấp thật
  chạy trên runner Windows qua GitHub Actions.

## Lỗi kết nối server cũng ghi vào winmng.log — 2026-12-20

- `src/transport.rs`: lỗi accept và lỗi bắt tay TLS của kết nối vào server
  giờ đi qua `logging::error` (in terminal + ghi `ERROR:` vào
  `<data dir>/winmng.log`) thay vì chỉ `eprintln!`; trước đây lỗi TLS bị bỏ qua
  hoàn toàn. Log vẫn bị xoá khi server thoát sạch (`logging::clear`), nên chỉ
  còn lại khi tiến trình dừng đột ngột hoặc đang chạy.

## Sửa theo review multi-relay — 2026-12-20

- `normalize_relay`: chuẩn hoá host về chữ thường và bỏ cổng mặc định (80/443),
  nên `http://Host`, `http://host:80` và `http://host` là một relay duy nhất
  (trước đây mỗi biến thể mở một kết nối, kết nối sau bị `hello_error`).
- `relay_targets` có chế độ `strict`: khi chạy server, một URL sai bị bỏ qua kèm
  log lỗi thay vì chặn toàn bộ manager khởi động; lệnh CLI relay vẫn báo lỗi.
- `--list-relay` dùng đúng cổng theo scheme (80/443) thay vì luôn 8766, và
  trả exit code khác 0 nếu có relay không kết nối được.
- `--add-relay` thử được địa chỉ IPv6 trần (tự thêm ngoặc vuông).
- ID client relay được đọc/ghi một lần trong `start_clients` trước khi spawn,
  tránh mỗi task sinh một ID khác nhau.
- Manager trả lời `hb` của relay bằng `hb_ack`, nên cột RTT trong trang relay có
  dữ liệu; `connect_ms` đo từ lúc gửi `hello_ack` (bỏ thời gian xếp hàng đăng ký).
- `/api/stats` công khai chỉ còn địa chỉ chính + cổng; danh sách IP giao diện,
  IP công khai và IP quan sát chỉ có ở `/api/admin/settings` sau đăng nhập.
- Log lỗi chứng chỉ CA có tiền tố relay; vòng reconnect cố định 12 giây được
  viết lại gọn (bỏ nhánh thừa). `MAX_RELAY_URL` còn 1 KiB để 50 URL vẫn nằm
  trong giới hạn 64 KiB của `config.json`.
- Kiểm chứng: `cargo fmt`/Clippy `-D warnings` sạch, 220 test Rust đạt, Node 299
  test (297 đạt, 2 skip), `relay_smoke`, `files_api_smoke` 15/15 và
  `browser_smoke` đạt với `target/debug/winmng`; thử tay `--add-relay` IPv6,
  `--list-relay` (exit 1 khi có relay chết), và manager nối relay thật.

## Manager nối nhiều relay bằng CLI, lỗi relay ghi vào log — 2026-12-20

- `relay.servers` (tối đa 50 URL, mỗi URL ≤ 2048 byte, tự dedup) trong
  `config.json`; vẫn tương thích `server` cũ và cờ `--server`/`--relay`.
  `--server` được gộp vào danh sách thay vì bị bỏ quên khi config đã có relay.
- Lệnh mới chạy xong thoát (`src/main.rs`, `src/relay.rs`, `src/config.rs`):
  `winmng --add-relay <ip[:port]>` (thiếu cổng thì dò 8766 → 80 → 443, chỉ lưu
  khi gặp relay WinMNG, in lỗi kèm các cổng đã thử), `winmng --list-relay`
  (kèm kiểm tra kết nối và độ trễ ms), `winmng --remove-relay <ip>` (xoá cả mục
  `server` cũ nếu trùng).
- Khi chạy server: mỗi relay một task, stagger 300 ms, reconnect cố định 12
  giây khi lỗi (reset sau 30 giây chạy ổn), log có tiền tố `[Forward <url>]`.
- Lỗi kết nối relay (reconnect, HTTP client, lưu client-id, lưu state) giờ đi
  qua `logging::error`: vừa in terminal vừa ghi `ERROR:` vào
  `<data dir>/winmng.log` (không ghi token).
- Kiểm chứng với binary debug + dữ liệu tạm: relay 8798 + manager
  `--server http://127.0.0.1:8798` → `/api/clients` có máy online
  (`connect_ms: 1`, `public_addr`), `/api/stats` có `offline_retention_days: 18`
  và block `address`; `--add-relay/--list-relay/--remove-relay` chạy đúng;
  deadline cổng chết ghi lỗi vào `winmng.log`. `cargo fmt`/Clippy sạch, 220
  test Rust đạt, Node 299 test (297 đạt, 2 skip), `files_api_smoke` 15/15,
  `relay_smoke`, `browser_smoke`, `standalone_smoke` đạt.

## Relay: tab Setup, địa chỉ công khai và độ trễ kết nối, giữ offline 18 ngày — 2026-12-20

- Trang Admin relay (`src/ui/relay_admin.html`) chia tab Setup/Machines/HTTP-HTTPS
  sau khi đăng nhập. Tab Setup "Thêm vào máy của bạn" hiện lệnh sẵn dùng
  `winmng --add-relay <ip:port>` và `winmng --add-relay <ip>`, nút Copy
  (`navigator.clipboard`, dự phòng chọn textarea + `execCommand`), ô nhập địa chỉ
  chỉnh được (chỉ lưu `localStorage`) và lệnh cập nhật ngay; ghi chú rằng trình
  quản lý thử cổng 8766 trước rồi 80/443 và in lỗi khi sai địa chỉ. Địa chỉ relay
  và cổng thật hiện ở đầu tab, nhãn "tự phát hiện" khi lấy được từ hệ thống.
- Phát hiện địa chỉ (`src/relay.rs`): IP giao diện cục bộ (sysinfo, ưu tiên IPv4
  LAN), tra cứu IP công khai `api.ipify.org` rồi `ifconfig.me/ip` với timeout
  ngắn, cache 5 phút (lỗi cache 30 giây, một lookup đồng thời), và
  `X-Forwarded-For`/`X-Real-IP` chỉ khi peer là loopback. Header không bao giờ được
  tin tuyệt đối: đánh dấu "detected" và cho admin ghi đè.
- Trang Home (`src/ui/relay_home.html`) hiện địa chỉ relay ở header; mỗi thẻ máy
  hiện IP công khai cạnh IP chính và độ trễ (RTT hoặc connect ms), tự cập nhật qua
  vòng poll 12 giây sẵn có (`/api/clients` + `/api/stats`).
- `/api/clients` thêm `public_addr` (IP peer quan sát được) cạnh `addr` (máy tự
  báo) và `connect_ms` (từ lúc nâng cấp WS đến `hello_ack`, giữ theo từng kết nối
  sống, làm mới bằng RTT mỗi lần `hb`/`hb_ack` qua `rtt_ms`). Tối ưu: chỉ sao
  chép giá trị cơ bản dưới khoá `Mutex` rồi mới tạo JSON; `/api/stats` và
  `/api/admin/settings` trả khối `address` với lookup đã cache, nên poll 12 giây
  không gọi dịch vụ IP lặp lại.
- Giữ offline đổi từ 20 xuống 18 ngày: `OFFLINE_RETENTION`, log, test đơn vị
  (đổi tên `..._eighteen_days`, biên 17/18 ngày, mốc 400 ngày), footer Home, hint
  Admin và `tests/relay_smoke.cjs` (`offline_retention_days` = 18); `/api/stats`
  tự trả 18.
- Bilingual en + vi qua `registerTranslations`; mọi dữ liệu người dùng/máy được ghi
  bằng DOM API/`textContent`, không nội suy HTML.
- Kiểm chứng: `cargo fmt`, Clippy `-D warnings`, `cargo test --locked` (219 test)
  và `cargo build --locked` sạch. Relay chạy `target/debug/winmng --relay` với
  `--root`/state tạm trên cổng 8799: `/`, `/admin`, `/api/clients`, `/api/stats`
  trả 200; `/api/stats` phát hiện IP công khai và cổng 8799;
  `/api/admin/settings` 401 khi chưa đăng nhập, 200 kèm `address` sau khi đăng nhập;
  HTML admin chứa lệnh `winmng --add-relay` và cơ chế copy. Thêm test
  `observed_ip_trusts_forwarded_headers_only_from_loopback`,
  `ipv6_addresses_are_bracketed_for_urls`,
  `clients_report_peer_ip_connect_and_heartbeat_latency`. Hạn chế: kết nối
  outbound thật trong cây làm việc hiện không dùng `--server` (lỗi ở
  `src/main.rs` do phần đa relay đang làm dở của agent khác), nên kiểm chứng
  trọn luồng client dựa trên test Rust và relay bản HEAD vốn đã qua
  `relay_smoke`.

## Hoàn thiện File Manager, bảo mật server và dọn lỗi audit — 2026-12-20

- File Manager (`src/features/files/file_manager.html`): thanh công cụ gọn lại,
  các nút ít dùng (tải từ URL, tạo/tải file, copy/cut/paste, nén/giải nén) nằm
  trong menu "More" (đóng khi bấm ra ngoài hoặc Escape); modal thao tác file chỉ
  hiện nút phù hợp (Sửa/Chỉ đọc theo giới hạn dung lượng, Chạy shell chỉ với
  script/exe) và thêm Đổi tên/Thuộc tính/Tải về; dưới 480px ba nút thao tác mỗi
  dòng xếp dọc, không tràn ngang. Dòng "Created" chỉ hiện khi server có ngày tạo.
- File API (`src/features/files/backend.rs`, `src/common/fs.rs`): giới hạn
  upload 256 MiB/file và 1 GiB/request khi stream, timeout đọc 60 giây và tổng
  30 phút; wget chặn đích loopback/private/metadata (kể cả sau redirect) và giới
  hạn 512 MiB; đổi tên/ghi không ghi đè ngầm, upload bắt buộc thư mục đích tồn
  tại; không xoá filesystem root hay thư mục dữ liệu; tên không phải UTF-8 được
  đánh dấu và không bị thao tác nhầm; copy_path ghi qua thư mục tạm và dọn khi
  lỗi, paste trả lỗi từng mục; editor từ chối nội dung không phải UTF-8; tìm
  kiếm đi đệ quy có giới hạn độ sâu/số mục và so khớp NFC tiếng Việt; giải nén
  ước lượng dung lượng thật từ metadata; 7z nén qua file tạm.
- Server: lỗi accept tạm thời không làm dừng server; `/login` chuyển hướng khi
  đã đăng nhập; rate-limit login dùng chung `AttemptLimiter` cho manager và
  relay, evict mục cũ nhất thay vì chặn IP mới; WebSocket metrics giới hạn
  64 KiB; thao tác module không còn thay thế process đang chạy; `--outbound-only`
  không bị chặn bởi cấu hình https thiếu chứng chỉ.
- Test: thêm `tests/files_api_smoke.cjs` (HTTP thật: auth, list/search,
  write/read, Range 200/206/416, rename/properties/delete, paste, nén/giải nén,
  archive nền, upload, wget phải bị chặn với đích private), `tests/files_actions.test.cjs`,
  `tests/settings_preferences.test.cjs`; cập nhật picker smoke theo trang Setting mới.
- Kiểm chứng cục bộ với `target/debug/winmng`: `cargo fmt --check` sạch, Clippy
  `-D warnings` sạch, 213 Rust test đạt, Node 299 test (297 đạt, 2 skip có sẵn),
  `files_api_smoke` 15/15, `browser_smoke`, `files_picker_browser_smoke`,
  `standalone_smoke`, `file_errors_smoke` đều đạt. Server debug chạy với dữ liệu
  tạm: `/login` 303 khi có cookie, `/api/files/drives` 200 / 401 khi không cookie,
  `/file_manager`, `/settings` 200, download Range 206.

## Ổn định test PTY khi chạy song song — 2026-12-20

- `native_pty_preserves_vietnamese_input_and_output` và
  `native_pty_canonical_read_preserves_telex_replacement_and_emoji_erasure`
  (`src/features/shell/backend.rs`) không còn dùng hạn chót cố định 3-10 giây.
  Thêm `wait_for_history` dùng chung: poll mỗi 10 ms với hạn chót tổng 30 giây,
  và khi quá hạn panic kèm toàn bộ history đã bắt được để biết shell chưa khởi
  động, input bị hỏng hay output chậm.
- Test tiếng Việt chờ shell sẵn sàng (marker `ready-pty-<pid>` do chính shell in
  ra, pid truyền qua tham số nên lệnh bị echo không chứa marker đầy đủ) trước khi
  gõ, thay vì giả định readline đã sẵn sàng ngay sau spawn.
- Giữ nguyên mọi assertion UTF-8/IME/Telex/emoji; không skip test nào.
- Kiểm chứng: `cargo fmt --check` và Clippy `-D warnings` đạt; `cargo test
  --locked` chạy lặp lại nhiều lượt, các test `native_pty*` luôn đạt kể cả khi cả
  suite chạy song song (có lượt mất ~26 giây do tải). Một số lượt đỏ do các test
  đang được agent khác sửa trong `features/files/backend.rs`
  (`download_urls_...`, `upload_reads_time_out_...`), không liên quan PTY.

## Tạo lại giao diện Server Relay bằng Tabler — 2026-12-20

- Dựng lại `src/ui/relay_home.html` và `src/ui/relay_settings.html` trên các
  lớp/utility Tabler nhúng sẵn (navbar, card, input-icon, btn, form-control,
  form-select, badge trạng thái, empty, pager) thay vì CSS tự viết chồng lên
  Tabler. Giữ nguyên route, giao thức API (`/api/clients`, `/api/admin/*`),
  chu kỳ làm mới 5 giây, tìm kiếm/phân trang, luồng đăng nhập admin và mọi
  text tiếng Việt; danh sách máy vẫn tạo bằng DOM, không nội suy HTML.
- `meta color-scheme` chuyển sang `light dark` để tôn trọng theme Tabler;
  bố cục co lại ở màn hình hẹp, nút "Vào máy" chiếm toàn hàng trên mobile.
- Sửa lỗi có sẵn ở trang Setting: nút "Lưu cài đặt" vẫn bị vô hiệu sau khi
  xác thực thành công; giờ được bật khi panel cài đặt hiện ra.
- Kiểm chứng cục bộ với `target/debug/winmng`: `cargo fmt --check`, build
  `--locked`, 187 Rust test và `tests/relay_smoke.cjs` đạt. Chụp Chromium thật
  qua relay tạm (`/tmp/opencode/relay-ui`) cho Home có một máy online, Home
  mobile 390px, Setting trước/sau đăng nhập: đúng bố cục, không tràn ngang.
  `tests/relay_browser_smoke.cjs` dừng ở bước Remote "No displays" (cùng lỗi
  trên bản HTML cũ) do host headless không có display, không liên quan giao
  diện relay.

## Relay Tabler, ID ổn định và quy trình debug — 2026-12-19

- Relay mới cấp ID ngẫu nhiên CSPRNG 8 ký tự, lưu riêng trong
  `winmng_client_id.txt`, giữ nguyên ID hiện có và từ chối đăng ký trùng khi máy
  cùng ID còn online. Bổ sung metadata có giới hạn và API tìm kiếm/phân trang;
  giao diện dùng Tabler local cùng license/hash metadata, không phụ thuộc CDN.
- Thêm `/settings` relay để đăng nhập bằng `pass.hash` trước khi đọc/lưu HTTP(S);
  kiểm soát same-origin, cookie HttpOnly/SameSite, giới hạn đăng nhập và cập nhật
  config hiện có thay vì ghi đè. Relay smoke kiểm tra xác thực, route CSS, ID,
  tìm kiếm, metadata và reconnect sau khi xóa `config.json`.
- Cập nhật `AGENTS.md`: phát triển dùng `cargo build --locked` và chạy
  `target/debug/winmng`; chỉ build release khi yêu cầu bản phân phối/chạy thật.
- Kiểm chứng hiện tại: `cargo fmt --check`, Clippy `-D warnings`, Rust tests
  187/187, Node tests 283 đạt/2 skip; Windows GNU `cargo check --all-targets`
  đạt. Relay, standalone và Chromium browser/mobile smoke đều đạt với debug.
  Không build release trong lượt này.
- Binary debug đang chạy bằng dữ liệu tạm ở `http://127.0.0.1:18766`; `/login`
  và CSS đều trả HTTP 200.
- Run Windows `50514665963`: cùng-session control từ session 0 tạo `cmd.exe`
  thành công; PsExec `-s -i 2` chạy `whoami /all` và trả mã 0. Mọi token cho
  target session 2 vẫn lỗi 5 dù thử desktop tường minh/rỗng/NULL, environment
  block/none, job breakaway và token WTS trực tiếp. Điều này loại trừ lỗi app
  image, PsExec/runner chung và environment; nghiêng về quyền truy cập desktop/
  station hoặc ngữ cảnh impersonation của target.
- Run `50547821493` xác nhận caller session 0 vẫn launch được; target session 2
  tiếp tục lỗi 5 cả với impersonation WTS, nhưng runner chưa có nhánh SYSTEM token
  impersonated / NEW_CONSOLE. Đã thêm biến thể theo PAExec: SYSTEM impersonated,
  new console hidden và `CREATE_SUSPENDED`; chỉ `ResumeThread` sau khi xác minh
  PID/session. `RevertToSelf` thất bại sẽ abort manager để không rò rỉ impersonation.
- Run Actions `50549230888` build/kiểm tra các target và Rust/client checks đều
  đạt, nhưng smoke Windows x64 vẫn lỗi 5 cho mọi biến thể tạo process; caller
  session 0 và PsExec vào session 2 vẫn chạy. Chưa đạt `HEALTH=204`, không coi
  thay đổi `CREATE_SUSPENDED`/console là đã sửa được lỗi.
- Commit `31c1f13` truyền `lpApplicationName` rõ ràng, nhưng Actions
  `50550142645` cho thấy không đổi kết quả: build, Windows artifacts, Rust/client
  tests và các target khác đạt; riêng smoke Windows x64 vẫn lỗi 5, không đạt
  `HEALTH=204`. Các token đều xác minh session 2; caller control session 0 và
  PsExec `-s -i 2` chạy được. Không coi thay đổi executable path là bản sửa lỗi.
- Probe trong Actions `50550950771` chạy thành công qua PsExec ngay tại session
  2: logon SID của WTS user token có ACE `WINSTA_ALL` trên `WinSta0` và full
  access trên desktop `Default`. Vì vậy chưa có bằng chứng thiếu ACL; không sửa
  DACL. Các build/kiểm tra khác đạt, nhưng smoke x64 vẫn lỗi 5.
- Commit `455267d` thử cả `CREATE_BREAKAWAY_FROM_JOB=true/false` với console
  mặc định/console mới và log job membership child. Actions `50551670709` vẫn
  nhận lỗi 5 ở tất cả các nhánh tạo trong session 2; nhánh không-breakaway cũng
  không đổi kết quả. Job membership child không thể quan sát vì API chưa tạo
  được process. Giả thuyết DACL thiếu quyền và riêng cờ breakaway đều không phù hợp.
- Đối chiếu [TightVNC `WTS.cpp`](https://github.com/chenall/tightvnc/blob/main/win-system/WTS.cpp)
  và [`CurrentConsoleProcess.cpp`](https://github.com/chenall/tightvnc/blob/main/win-system/CurrentConsoleProcess.cpp):
  duplicate primary token, đặt `TokenSessionId`, thử `TokenUIAccess=1`, rồi gọi
  `CreateProcessAsUser`. [Microsoft UIAccess docs](https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-securityoverview)
  giới hạn UIAccess cho accessibility app có manifest, Authenticode và cài trong
  đường dẫn được bảo vệ. Binary WinMNG chưa đáp ứng, nên không bật UIAccess tùy tiện.
- Thử [Task Scheduler `IRegisteredTask::RunEx`](https://learn.microsoft.com/en-us/windows/win32/api/taskschd/nf-taskschd-iregisteredtask-runex)
  với [`TASK_RUN_USE_SESSION_ID`](https://learn.microsoft.com/en-us/windows/win32/api/taskschd/ne-taskschd-task_run_flags)
  và [`TASK_LOGON_INTERACTIVE_TOKEN`](https://learn.microsoft.com/en-us/windows/win32/api/taskschd/ne-taskschd-task_logon_type): task tạm chạy agent bằng token user đã đăng nhập ở session đích. Actions `50552793634` dừng trước `RunEx` vì `-AllowDemandStart` không tồn tại trong cmdlet ScheduledTasks; mặc định đã demand-start.
- Actions `50553277024` chứng minh RunEx thực sự khởi động `winmng.exe` dưới user đích: PID 7128 ở session 2, SID khớp WTS user và authenticated `TASK_SCHEDULER_HEALTH=204`; cleanup stop task/process đạt. Tuy nhiên manager production `ensure_agent` trong cùng lượt vẫn exit 1 / lỗi 5. CI xanh nhầm vì điều kiện cũ chỉ tìm chuỗi chung `HEALTH=204` nên task probe được tính thay production. Đã siết workflow yêu cầu `ensure_agent` thành công và đúng dòng health của production; không coi run này là production pass.
- Task Scheduler là broker khả thi nhất, nên đã tích hợp vào production:
  `src/session_launch.rs` thêm broker COM qua `IDispatch` (không thêm crate;
  `ITaskService`/`ITaskFolder`/`IRegisteredTask` khai báo vtable cục bộ) đăng ký
  task `WinMNG-SessionAgent-<sid>` bằng XML `InteractiveToken`, gọi `RunEx` với
  `TASK_RUN_USE_SESSION_ID`, và `ensure_agent` chỉ chuyển sang broker này khi
  `CreateProcessAsUserW` trực tiếp thất bại. Task được `Stop`+`DeleteTask` khi
  đổi token hoặc lúc shutdown.
- Agent do task chạy không phải con của manager trong cây process (parent là
  Task Scheduler service), nên thêm `--agent-parent-pid`: agent tự thoát khi
  manager biến mất (`process_is_running`), tránh để lại process mồ côi.
- Run `50569295189` (commit `acb5c3d`) đã chạy nhánh production nhưng
  `CoCreateInstance(TaskScheduler)` với `CLSCTX_LOCAL_SERVER` trả
  `0x80040154` (class not registered), dù PowerShell `Schedule.Service` cùng
  session hoạt động. Đổi sang `CLSCTX_SERVER` (in-proc handler + local server)
  như PowerShell dùng.
- Run `50569828354` (commit `46bf7d9`) kích hoạt Task Scheduler được, nhưng
  fallback dừng ở `Cannot resolve the account name for session 2`: SID trả về
  trỏ vào buffer `TOKEN_USER` đã bị free trước khi `LookupAccountSidW`. Đã gộp
  tra tên tài khoản vào trong phạm vi buffer còn sống.
- Run `50570289519` (commit `065a14a`) vào được nhánh Task Scheduler nhưng
  manager crash `0xC0000005` sau `RunEx`: `IRunningTask` bị Release hai lần
  (thủ công rồi bởi Drop của `ComPtr` tạm). Đã bỏ Release thủ công, để đúng
  một lần Drop sở hữu.
- Run `50571358634` (commit `66f9030`) cho thấy COM kết nối được (`Connect`,
  `GetFolder` đạt) và crash nằm trong `RegisterTask`. Nguyên nhân: `IDispatch`
  nhận tham số theo thứ tự đảo ngược khai báo, nhưng `call` truyền xuôi, nên
  server đọc `BSTR` path từ slot `VT_EMPTY`. Đã đảo `rgvarg` và giữ stage log.
- Run `50571869221` (commit `4cf3a49`) đăng ký task và `RunEx` thành công;
  crash xảy ra sau khi release `IRunningTask`, khi dọn COM. Hai lỗi: `Drop`
  của `TaskScheduler` gọi `CoUninitialize` trước khi field `folder` được
  release (Drop của struct chạy trước Drop của field), và `S_FALSE` (COM đã
  được caller khởi tạo) vẫn bị coi là cần `CoUninitialize`. Đã tách
  `ComApartment` khai báo sau `folder` và chỉ dọn khi `hr == S_OK`.
- Run `50572366075` (commit `7bb0dc1`) xanh: production `ensure_agent` dùng
  Task Scheduler đạt (`Session agent launch: Task Scheduler task
  WinMNG-SessionAgent-2`, `HEALTH=204 Session-agent smoke passed: target
  session 2`, manager exit code 0) trên Windows x64. Sau đó đã bỏ stage log
  chẩn đoán.
- Run `50572797380` (`d4801ed`) xanh ở cả 5 job. Đóng nốt lỗ hổng vòng đời:
  `ensure_agent` không còn coi agent do task là sống mãi; `GetState` qua COM
  (`task_scheduler_agent_running`) kiểm TASK_STATE_RUNNING để phát hiện agent
  đã chết và khởi chạy lại thay vì tái dùng task cũ.
- Local: fmt, Linux/Windows GNU Clippy `-D warnings`, `cargo test --locked`
  (189 đạt, gồm unit test XML task), Node 285 đạt/2 skip. Chưa có runtime
  Windows cho nhánh Task Scheduler; cần Actions để xác nhận smoke production.

## Khắc phục tạo agent xuyên session trong job Windows — 2026-12-19

- Log Windows mới cho thấy manager gọi từ session 2 tới session 1; các token user,
  SYSTEM và winlogon đều nhận `ERROR_ACCESS_DENIED`, kể cả khi bỏ `lpDesktop`.
  Manager LocalSystem được handoff vào job kill-on-close riêng; ban đầu nghi job
  không cho child break away. Kết quả mới cho thấy lỗi vẫn xảy ra dù smoke xác
  nhận breakaway-enabled job và cờ breakaway đã bật, nên job không phải nguyên
  nhân duy nhất.
- Chỉ job của manager LocalSystem handoff bật `JOB_OBJECT_LIMIT_BREAKAWAY_OK`;
  các job shell/module/process giữ nguyên kill-on-close không-breakaway. Riêng
  agent dùng `CREATE_BREAKAWAY_FROM_JOB`; vòng đời vẫn do process handle/session
  manager sở hữu và dọn dẹp.
- Kiểm chứng runtime Windows cho thay đổi này chưa thực hiện; cần chạy lại smoke
  trên máy Windows với cùng luồng session 2 -> 1. Không coi thay đổi cờ/job là
  đã khắc phục cho tới khi log có process đúng session và health check thành công.

## Sửa launcher agent cross-session trên Windows — 2026-12-19

- Thêm `src/session_launch.rs` dùng `CreateProcessAsUserW`, kiểm tra session
  thực tế của process trước khi trả handle; thử token user, LocalSystem và
  winlogon theo thứ tự. Không kế thừa handle/pipe/stdio; agent vẫn giao tiếp
  bằng TCP loopback đã xác thực. `windows_agent.rs` chuyển launcher production
  và diagnostics sang module này; thêm `examples/session_probe.rs`.
- Workflow tải binary lên GitHub Actions artifact ngay sau build/kiểm tra binary,
  trước bước smoke Windows cross-session; vì vậy artifact vẫn có sẵn để tải nếu
  runtime smoke sau đó lỗi.
- Smoke PowerShell/Actions chạy manager trong Scheduled Task LocalSystem,
  cấp quyền tạm cho thư mục chẩn đoán mới, lưu session/privilege/log và đối
  chứng PsExec đã xác thực Authenticode; dọn task/file sau chạy. Chỉ báo đạt
  khi report có `HEALTH=204` từ health check agent có token.
- Review bổ sung: mỗi lần retry desktop cấp command line buffer mới; WTS lỗi
  hoặc session không ở trạng thái Active/Connected/Shadow/Disconnected/Idle
  sẽ fail closed, không thử tạo process.
- Kiểm chứng cục bộ: fmt và `git diff --check` đạt; Windows GNU
  `cargo check --all-targets` đạt (còn hai cảnh báo khai báo extern cũ trong
  `remote_h264.rs`). Clippy Windows GNU đạt khi bỏ qua các cảnh báo sẵn có
  `collapsible_if` trong relay và khai báo extern trùng; riêng module mới
  cũng qua check/clippy target MSVC bằng project probe tối thiểu.
  `cargo build --release --locked`, standalone smoke đạt. Node tests: 282 đạt,
  2 skip. 185 Rust tests đạt khi bỏ qua 2 test relay không liên quan đang lỗi
  trong working tree; cả suite đầy đủ có cùng hai lỗi đó. Browser smoke không
  chạy được vì máy thiếu `chromium-browser`.
- Chưa chạy PowerShell smoke hay Windows runtime trên máy này; cần GitHub
  Actions/Windows để xác nhận script và khởi chạy chéo session thực tế.
  Check MSVC toàn ứng dụng chưa thực hiện được do dependency native yêu cầu
  môi trường Windows (`ring`/`turbojpeg-sys`), không coi probe module là runtime.
  Khi ghi mục này, preview release từng chạy với root dữ liệu tạm tại
  `http://127.0.0.1:18766`; preview cũ đã dừng và được thay bằng debug server
  (xem mục mới nhất). Không dùng dữ liệu thật.

## Làm mới native client theo giao diện web — 2026-12-19

- Bổ sung theme/palette dùng chung theo giao diện web, tùy chọn riêng của native
  (sáng/tối, tiếng Việt, cỡ chữ terminal), login, navbar, drawer, appearance và
  màn hình settings. Restyle dashboard, file manager, module store và remote
  desktop; hỗ trợ chuyển tới tab do từng module manifest cung cấp.
- Nối dashboard shell mới với các panel và tải lại danh sách module sau thay
  đổi. Sửa UI module drawer để phân biệt active built-in/modules. Settings native
  giữ chức năng quản trị HTTP/HTTPS phía server, bên cạnh các tùy chọn cục bộ.
- Thêm/cập nhật kiểm thử theme/prefs; lint native sạch với `clippy -D warnings`.
- Kiểm chứng cục bộ: `cargo fmt --all -- --check`, `cargo clippy --all-targets --locked -- -D warnings`, native client 14 test đạt, server 187 test đạt và Node tests đạt (có test được skip do môi trường). Cả server và native client release đều build thành công.
- Chạy server release trên `127.0.0.1:18765` với root tạm; native API smoke xác thực thành công và kiểm tra metrics, files, modules, monitors, settings cùng PTY. Standalone smoke đạt.
- Chụp UI smoke cho login/dashboard/files/terminal/remote/modules/settings bằng Xvfb và Vulkan llvmpipe; ảnh PNG đặt trong `/tmp/opencode/native-smoke-final/ui/`. Browser smoke không chạy được vì môi trường thiếu `chromium-browser`.
- Chưa kiểm chứng runtime APK Android hoặc binary Windows native trong lượt này.

## Kiểm thử runtime agent session trên Windows Actions — 2026-12-17

- Thêm chế độ nội bộ `--smoke-session-agent` để chạy chính
  `windows_agent::ensure_agent` và xác thực health HTTP 204, cùng script CI
  `scripts/windows_session_launch_smoke.ps1`. Job Windows x64 gọi binary này
  từ Scheduled Task LocalSystem ở session 0, nhắm tới session interactive của
  runner; vì thế test chạy đúng luồng production gồm WTS user token, SYSTEM
  fallback, `CreateProcessAsUserW` và health check agent.
- Kiểm chứng: đang chờ GitHub Actions chạy bước runtime mới. Bản Windows Actions
  chỉ cung cấp một interactive session; test này xác nhận khởi chạy chéo từ
  session 0 vào session runner, nhưng không kiểm tra đồng thời hai user session
  độc lập hoặc desktop capture/input thực tế.
- Lần chạy đầu của smoke test manager exit code 1 nhưng script orchestration
  ghi đè mất stdout/stderr và báo cáo chẩn đoán. Đã sửa để giữ báo cáo và đính
  kèm toàn bộ nội dung khi bước CI thất bại; cần chạy lại để lấy lỗi Win32 cụ thể.
- Runtime Actions `49936753927` đã thực sự chạy manager LocalSystem ở session 0
  nhắm session 2: cả user/SYSTEM token và cả desktop chỉ định/để trống đều trả
  `CreateProcessAsUserW: Access is denied (os error 5)`. Do đó retry desktop
  không khắc phục lỗi. Đã đổi duplicate-token access thành `TOKEN_ALL_ACCESS`
  tường minh và bật thêm `SeTcbPrivilege` trước launch; chờ Actions xác nhận
  giả thuyết này hoặc cung cấp lỗi tiếp theo.
- Actions `49937997584` tiếp tục xác nhận cùng lỗi 5 sau thay đổi quyền token.
  Đã thêm phép thử chẩn đoán ngay trước production smoke: cùng API, desktop,
  environment và cờ tạo process sẽ lần lượt thử `C:\Windows\System32\whoami.exe`
  và chính image WinMNG với token user/SYSTEM; log gồm session ID của token,
  đường dẫn image, PID hoặc lỗi API. CI cũng in thuộc tính và ACL của image.
  Đây là phép phân biệt lỗi token/session với quyền thực thi/đọc binary; chưa
  có kết quả cho tới khi Actions chạy commit kế tiếp.
- Kết quả `49939401741`: cả `whoami.exe` trong `System32` và WinMNG đều lỗi 5
  với cả hai token, trong khi cả hai token báo đúng session 2. Vì vậy loại trừ
  ACL riêng của image. Probe tiếp theo bổ sung launch không environment/cờ,
  launch bằng token caller tại session 0, kiểm tra privilege cần thiết và
  so sánh `CreateProcessWithTokenW`, đồng thời ghi lại session thực của process
  nếu API đó thành công; vẫn không dùng API này cho production vì không nhắm
  session token.

## Thử lại khởi chạy agent khi desktop ACL bị từ chối — 2026-12-17

- `windows_agent.rs`: khi `CreateProcessAsUserW` với `winsta0\\default` bị từ
  chối, thử lại với `lpDesktop` để trống cho cả token user và token LocalSystem.
  Nếu retry vẫn lỗi, thông báo giữ lỗi của cả lần chỉ định desktop và lần retry.
- Kiểm chứng: chưa build/test local theo yêu cầu; chờ GitHub Actions. Retry
  runtime cần xác nhận trên Windows nhiều phiên đăng nhập.

## Sửa lỗi Access Denied khi tạo agent session Windows — 2026-12-17

- Nếu `CreateProcessAsUserW` từ chối token user của session, thử tiếp
  token LocalSystem, đặt `TokenSessionId` session đích rồi thử
  `CreateProcessAsUserW` lần nữa (cần manager chạy LocalSystem/service).
  Không dùng `CreateProcessWithTokenW` làm fallback vì Windows chạy tiến trình
  theo session của caller, không phải session trong token.
- Bật và xác nhận `SeAssignPrimaryTokenPrivilege`, `SeIncreaseQuotaPrivilege`
  và `SeTcbPrivilege`; nếu không được cấp, log báo chính privilege thiếu thay
  vì tiếp tục đến lỗi Access Denied chung.
- Khi mọi nhánh thất bại, log giữ cả lỗi Win32 của từng cách thay vì chỉ lặp
  `CreateProcessAsUserW: Access Denied`, giúp xác định nhánh/privilege tiếp theo.
- Kiểm chứng: Clippy `-D warnings` Linux và Windows GNU, 181 test Rust, 284
  test Node, build release Linux musl và Windows GNU đều đạt. Preview binary
  mới tại `http://127.0.0.1:8767` trả HTTP 200 cho login/CSS/JS và giữ nguyên
  dữ liệu thử tạm. Chưa thể xác nhận runtime hai session trên máy Linux này;
  cần cài binary Windows mới để kiểm chứng end-to-end trên Windows.

## Sửa điều khiển session Windows khác — 2026-12-17

- Tham khảo toàn bộ phần remote của `dwservice/agent`: dịch vụ chạy ở
  session 0 rồi dùng `DuplicateTokenEx` + `SetTokenInformation(TokenSessionId)`
  + `CreateProcessAsUserW` với `winsta0\default` để đưa tiến trình GUI/chụp vào
  session đích; repo đó còn thiếu đường dẫn tới session không phải console.
- `windows_agent.rs`: ưu tiên `WTSQueryUserToken` của session đích. Khi không
  có token user, LocalSystem dùng token SYSTEM nhân ra, đổi `TokenSessionId`,
  tạo env và chạy agent trong session đó; lỗi báo rõ cần chạy dịch vụ/
  LocalSystem. `system_token()` ưu tiên `winlogon.exe` của session hiện tại
  thay vì `services.exe` session 0 khi handoff từ admin.
- Session Disconnected/Idle/Shadow có user đăng nhập được điều khiển; session
  Down/Init hoặc không có user vẫn bị từ chối. `start_agents` dùng cùng quy tắc
  với `ensure_agent`.
- Mỗi agent nhận cổng loopback do manager cấp (`--agent-port`) thay vì cố định
  `18000 + session`, tránh agent mồ côi chiếm cổng làm remote session đó hỏng.
- Kiểm chứng: Clippy `-D warnings` cho Linux và Windows GNU, build release
  Windows GNU và musl Linux thành công, 181 test Rust, 284 test Node và các
  smoke discovery/native/standalone/browser/remote controls đạt. Chưa có máy
  Windows hai session để thử runtime trực tiếp; phần Windows đã biên dịch và
  được kiểm chứng logic bằng unit test.

## Remote tự dò và xác nhận nguồn X11, Wayland, DRM — 2026-12-16

- `src/features/monitor/remote_discovery.rs` tìm socket X11 trong
  `/tmp/.X11-unix`, socket Wayland trong runtime directory và thiết bị DRM.
  Ưu tiên môi trường được truyền vào, tìm Xauthority tương ứng và chỉ đưa
  vào danh sách nguồn đã chụp được. Mỗi phép thử có hạn 700 ms; tối đa bốn
  tác vụ và khoảng 1,6 giây cho một lượt, giới hạn số ứng viên/bộ đệm.
  Cache 10 giây, `?refresh=1` dò lại với khoảng nghỉ tối thiểu 500 ms.
- `remote_x11_capture.rs` dùng chung deadline cho kết nối, xác thực, đọc
  geometry, GetImage và RANDR. Thử tối đa tám screen, screen được yêu cầu
  trước; kiểm định dạng pixel và ảnh 1×1, dùng geometry hiện tại và lọc vùng
  RANDR ngoài root. Kết nối Unix nonblocking tránh treo khi backlog đầy;
  không tạo worker input/clipboard khi dò.
- `remote_gpu.rs` chỉ nhận thiết bị DRM thực và vẫn yêu cầu
  `WINMNG_FFMPEG=1`. Thử ảnh PPM hoàn chỉnh để lấy kích thước thật, giữ cạnh
  lẻ, bỏ lệnh `ffmpeg -version` và thu hồi cả nhóm process khi hết thời gian.
- `backend.rs` và `monitor.html` dùng ID `source` ổn định cho video,
  screenshot, input và clipboard. Hai nguồn cùng monitor index vẫn tách biệt;
  nguồn mất phải báo lỗi thay vì đổi desktop. Giữ API danh sách dạng array,
  tương thích lựa chọn Windows/client cũ, giữ lựa chọn lưu khi nguồn tạm mất
  và đổi lựa chọn `local:1` cũ sang nguồn tương ứng.
- `remote_x11.rs`/`remote_x11_capture.rs` dùng chung `monitor_layout` cho dò
  nguồn, capture và worker input/clipboard: giữ thứ tự RANDR của server, bỏ
  mục rỗng/ngoài root, giới hạn prefix và fallback geometry root hiện tại.
  Index monitor vì thế khớp giữa danh sách, ảnh chụp và điều khiển.
- `update_rdp_settings` bắt đầu từ cấu hình hiệu lực (giá trị JSON cộng cờ
  CLI) thay vì đọc lại từ đĩa. Cập nhật một phần như đổi `scale` không còn
  vô tình tắt `--allow-remote-input` đã báo qua API settings.
- Kiểm chứng trên bản release musl dựng lại: `cargo fmt --check`, Clippy
  `-D warnings`, 179 test Rust và 284 test Node đạt. Smoke discovery chạy
  liên tiếp ba lần với hai Xvfb xác thực, socket X11/Wayland treo và grim
  giả: mỗi lượt dò 730–951 ms, cache/refresh, định tuyến source, từ chối
  source lạ/mất và dọn process group đều đạt. Các smoke standalone, native
  remote, browser và remote controls cũng đạt. Preview dùng binary mới chạy
  tại `http://127.0.0.1:8767` với thư mục dữ liệu tạm, giữ nguyên hash mật
  khẩu/ID client. Chưa có compositor Wayland
  hay DRM/KMS thật trong máy kiểm tra; hai backend đó mới chỉ thử bằng fixture.

## Remote nén JPEG bằng TurboJPEG với SIMD — 2026-12-16

- `Cargo.toml`/`Cargo.lock` thay `jpeg-encoder` bằng `turbojpeg` 1.6.0,
  `turbojpeg-sys` 1.2.0 và libjpeg-turbo 3.1.0 đi kèm. Liên kết tĩnh,
  dùng binding có sẵn và bắt buộc SIMD; không cần thư viện JPEG bên ngoài
  khi chạy binary.
- `src/features/monitor/backend.rs` giữ bộ nén và bộ đệm riêng cho mỗi luồng
  chụp, đọc trực tiếp BGRA theo bước dòng và vị trí vùng thay đổi. Bộ đệm
  đầu ra mượn không cho native tự cấp phát lại; tăng có giới hạn khi thiếu
  chỗ, giữ cả gói trong 24 MiB. Giữ header 16 byte, JPEG tuần tự và metadata
  `encoder: builtin` để tương thích client. Chất lượng 10–89 dùng 4:2:0,
  90–100 dùng 4:4:4 như trước.
- `remote_gpu.rs` dùng chung bộ nén cho screenshot; FFmpeg chỉ còn lấy ảnh
  DRM/KMS dạng PPM, bỏ nhánh nén MJPEG riêng. Giữ giới hạn pixel, bộ đệm,
  timeout và permit của nguồn chụp.
- Hai workflow chuẩn bị CMake, NASM trên x64 và compiler NEON trên ARM64;
  giữ bốn target, cache theo target và artifact chỉ chứa binary. Kiểm tra
  Windows từ chối cả CRT động lẫn JPEG DLL. Script Windows tự chuẩn bị
  CMake/NASM/Ninja portable có SHA-256; script Unix báo rõ công cụ thiếu.
  `README.md` bổ sung yêu cầu và cách build tương ứng.
- Kiểm tra cục bộ đạt `cargo fmt`, Clippy không cảnh báo, 153 test Rust
  và 273 test Node; ba test script build được chạy lại sau chỉnh portability,
  không bỏ qua test PowerShell. Bản Linux x64 musl release có kích thước
  11.500.472 byte, tăng 414.032 byte (3,7%); `readelf` xác nhận không có
  interpreter động hoặc thư viện dùng chung, CMake xác nhận SIMD bật.
- Bản release chạy độc lập với HTML/CSS/JS nhúng và qua smoke Chrome cho
  giao diện, File Manager, Terminal/IME tiếng Việt. Remote X11 trực tiếp và
  qua relay đạt bốn luồng chụp, JPEG vùng thay đổi, ACK trì hoãn và điều khiển
  khi TCP video nghẽn 6 giây. Chrome giải mã đúng màu ảnh 641×481 và HTTP
  screenshot; nguồn `grim` mô phỏng đổi 64→65→64 cũng đạt.
- Đo riêng encoder trên Linux x64 musl release, ThinLTO, cùng ảnh BGRA tổng
  hợp dạng desktop, 8 lượt làm nóng và 60 lượt mỗi bộ nén, đổi thứ tự cũ/mới
  xen kẽ. Thời gian gồm tạo packet; TurboJPEG tái sử dụng compressor giống
  capture worker. Kết quả cục bộ phụ thuộc tải máy, không đại diện FPS hoặc
  tốc độ mạng:

  | Vùng ảnh, chất lượng | Cũ p50/p95 (ms) | TurboJPEG p50/p95 (ms) | Tăng tốc p50 | JPEG cũ/mới (byte) |
  | --- | ---: | ---: | ---: | ---: |
  | 640×480, Q70 | 12,423 / 22,752 | 3,571 / 6,183 | 3,48× | 73.164 / 73.192 |
  | 1920×1080, Q70 | 79,722 / 97,702 | 18,172 / 24,783 | 4,39× | 509.123 / 505.895 |
  | 641×481 tại (17,23), Q70 | 13,986 / 21,159 | 4,196 / 6,631 | 3,33× | 110.752 / 109.037 |
  | 1920×1080, Q100 | 188,116 / 244,029 | 40,778 / 49,015 | 4,61× | 2.116.270 / 2.116.270 |

- Đo hai binary release nối tiếp trên Xvfb 640×480, Q70, trần 60 FPS,
  40 lần cuộn chữ qua loopback bằng `NATIVE_REMOTE_BENCH`. Vẽ → WebSocket
  p50/p95 giảm từ 30,2/40,9 xuống 20,2/29,2 ms. Với ACK giữ 200 ms mỗi lượt,
  ACK → WebSocket giảm từ 23,2/43,2 xuống 12,8/19,5 ms. JPEG trung bình mỗi
  cập nhật ở phép đo vẽ giảm từ 106.767 xuống 103.542 byte; đây là độ trễ
  máy chủ đến socket, chưa gồm trình duyệt giải mã/vẽ hoặc mạng Internet.
- Probe riêng dependency TurboJPEG đã cross-build/link release ARM64 Linux
  musl với NEON và Windows x64 GNU với SSE2/AVX2, không phụ thuộc JPEG DLL.
  Probe ARM64 chạy dưới QEMU đạt encode/decode 4:4:4, 4:2:0 và tái sử dụng
  compressor sau lỗi thiếu bộ đệm. Đây chưa phải build/runtime toàn ứng dụng
  trên hai target; Windows GNU vẫn dùng CRT hệ thống `msvcrt.dll`.
- Đã chạy đúng binary mới ở cổng 8767 bằng thư mục dữ liệu tạm của lượt trước,
  giữ cấu hình, hash mật khẩu và ID; trang đăng nhập, CSS và JS trả HTTP 200.
  Chưa chạy hosted CI, toàn ứng dụng trên Windows/ARM64 hoặc nguồn DRM/KMS thật.

## Remote chỉ dùng JPEG để rút ngắn thời gian build — 2026-12-14

- `Cargo.toml` và `Cargo.lock` bỏ `nanocodec`, `rusty_h264-encoder` và
  `rusty_h264-common`. Tắt `loader` của MiniJinja vì các template được nhúng
  và đăng ký trực tiếp. Tắt `xattr` của `tar` vì File Manager tự ghi từng
  tệp khi giải nén. Cây phụ thuộc build và chạy trên Linux x64 musl giảm
  từ 183 xuống 169 gói nếu tính cả `winmng`, mỗi phiên bản tính một lần.
- Bỏ `remote_cpu.rs`, `remote_codec.rs`, mã chuyển đổi Raw và phần chọn
  bộ mã hoá ngoài. `backend.rs` luôn gửi JPEG sau header vùng ảnh 16 byte.
  Giữ `desktop_format` cho trình duyệt cũ và chỉ công bố JPEG ở API
  capabilities. `WINMNG_FFMPEG=1` chỉ còn cho chụp DRM/KMS trên Linux.
- `monitor.html` bỏ lựa chọn codec, encoder, preset, Raw, WebCodecs và
  MediaSource. Cấu hình cũ chuyển sang JPEG, giữ tuỳ chọn màn hình, tốc độ,
  tỷ lệ, chất lượng, độ phân giải và clipboard. Trình duyệt xác nhận sau khi
  vẽ từng ảnh, giới hạn mỗi gói ở 24 MiB và tối đa hai khung chờ xác nhận.
- Đã đo build Linux x64 musl `--release --locked --offline` với thư mục
  target trống, các gói đã tải sẵn, giữ ThinLTO và strip symbols. Lần build
  này mất 3 phút 08 giây. Sau khi sửa giới hạn gói trong HTML nhúng, build
  lại với cache mất 1 phút 51 giây. Chưa đo build sạch bản cũ cùng điều kiện.
- Bản static PIE `./winmng` giảm từ 28.117.896 xuống 11.086.440 byte (60,6%).
  Đã thay tiến trình thử ở cổng 8767 bằng đúng binary release, giữ nguyên
  cấu hình tạm và xác nhận trang đăng nhập, CSS, JS trả HTTP 200.
- Đạt `cargo fmt`, Clippy Linux và Windows GNU, 150 test Rust gồm TAR.GZ,
  270 test Node và kiểm tra kiểu Linux ARM64 musl. Đã chạy độc lập, kiểm tra
  trang nhúng, Shell và Remote trong Chrome Linux. Chưa chạy trên Windows
  hoặc ARM64.
- `tests/native_remote_smoke.cjs` dùng libjpeg riêng để kiểm tra ảnh, không
  liên kết thư viện đó vào `winmng`. X11 trực tiếp và qua relay đều đạt với
  bốn luồng chụp, khung chỉ chứa vùng thay đổi, ACK bị giữ và điều khiển khi
  luồng ảnh nghẽn 6 giây. Nguồn `grim` mô phỏng đổi chiều rộng 64→65→64.
  Chrome nhận đúng màu và xác nhận từng ảnh ở 641×481 với cấu hình cũ
  H.264, H.265, AV1 và Raw. Máy chủ X11 không gọi FFmpeg.

## Remote giữ H.264 khi kết nối lại, thêm AV1 và H.265 trên CPU — 2026-12-14

- Đã tái hiện trong Chrome việc `monitor.html` chuyển từ H.264 sang JPEG rồi
  lưu đè cấu hình ngay sau một lần lỗi giải mã. Bản sửa xin lại khung đầu,
  sau đó thử mỗi chế độ giải mã tương thích còn lại một lần. Khi phải dùng
  JPEG tạm thời, các thay đổi như FPS vẫn giữ codec, encoder và preset video
  đã lưu. Tải lại trang sẽ thử lại codec đó.
- `backend.rs` phân biệt `capture_error` và `encoder_error`. Lỗi chụp hoặc hết
  chỗ chụp không làm đổi codec. `tests/remote_webcodecs_smoke.cjs` kiểm tra
  hai lỗi giải mã liên tiếp và một lần ngắt chụp trên trang Remote nhúng.
  Bốn lần kết nối đều dùng H.264 và hiển thị đúng ảnh mới. Khi mô phỏng lỗi
  kéo dài đến hết các lựa chọn, tải lại trang khôi phục H.264 `balanced`.
- `remote_cpu.rs` báo rõ H.264 không đảo thứ tự ảnh và chỉ cần bộ đệm một ảnh.
  `tests/native_remote_smoke.cjs` kiểm tra SPS bằng `trace_headers`, giải mã
  qua lần IDR định kỳ, thử chiều rộng 64→65→64 và ngắt nguồn chụp thật sự
  trong môi trường thử nghiệm. Không cần FFmpeg để chạy máy chủ.
- `remote_codec.rs` và `remote_cpu.rs` dùng `nanocodec` cho `rust-h265` và
  `rust-av1`. Cả ba codec dùng chung bộ đệm I420, đệm cạnh lẻ, bỏ qua ảnh
  không đổi và có preset `fast` hoặc `balanced`. AV1 và HEVC chỉ dùng một
  lớp thời gian. WebCodecs và MediaSource đọc thông tin luồng theo kích thước
  thực. Trình duyệt thiếu bộ giải mã vẫn hiện tên codec và lý do không chọn được.
- Thử riêng khung chữ 640×480 ở các mức chất lượng 10, 70 và 100 cho cả ba
  codec. Khi tăng chất lượng, dung lượng và PSNR độ sáng so với ảnh Raw đều
  tăng. Các codec không có cùng thang chất lượng cảm nhận.
- Đo trên bản release Linux x64 musl, Xvfb 640×480, 40 lần cuộn chữ trên
  loopback, trần 60 FPS, chất lượng 70, preset `fast`, một khung chờ ACK.
  Bảng ghi số byte dữ liệu ảnh, không tính header. Cột cuối là phép đo riêng
  với `NATIVE_REMOTE_BENCH=ack`, bắt đầu tính sau khi giữ ACK 200 ms.

  | Codec | Khung đầu | Trung bình mỗi cập nhật | Vẽ → WebSocket p50/p95 (ms) | ACK → WebSocket p50/p95 (ms) |
  | --- | ---: | ---: | ---: | ---: |
  | JPEG | 113.167 | 106.767 | 25,0 / 35,0 | 15,0 / 51,3 |
  | H.264 | 116.501 | 2.609 | 19,0 / 31,4 | 9,7 / 16,1 |
  | H.265 | 112.480 | 3.070 | 21,6 / 33,0 | 13,1 / 20,4 |
  | AV1 | 126.263 | 3.167 | 21,2 / 32,0 | 11,3 / 17,2 |

- Khi đặt `NATIVE_REMOTE_PRESET=balanced` cùng `NATIVE_REMOTE_BENCH=1`, AV1
  dùng trung bình 1.333 byte/cập nhật (p50/p95 là 20,1/31,2 ms), H.265 dùng
  2.020 byte (22,5/33,2 ms). H.264 `balanced` tốn 48.179 byte (86,7/220,2 ms)
  trên mẫu này, nên ưu tiên `fast` cho H.264 khi cuộn văn bản.
- X11 trực tiếp và qua relay đều đạt kiểm tra bốn luồng chụp, trả ảnh hiện
  tại sau khi giữ ACK, đổi preset, dừng truyền khi ảnh đứng yên và giữ điều
  khiển khi video bị nghẽn sáu giây. FFmpeg dùng riêng ở phía kiểm tra đã
  giải mã cả ba định dạng. Không ghi nhận máy chủ gọi FFmpeg khi tắt tuỳ chọn.
- Với MediaSource, sau khi đã hiện khung đầu, nếu có dữ liệu mà Chrome chưa
  phát thì yêu cầu phát đúng khung sau 50 ms thay vì 150 ms. Chỉ xác nhận
  khi trình duyệt đã hiển thị khung ứng với mốc thời gian yêu cầu.
- `NATIVE_REMOTE_BENCH=browser` kiểm tra màu trên canvas của trang nhúng qua
  40 lượt cuộn. Trên Chrome Linux, H.264 `fast` đạt p50/p95 từ lệnh vẽ X11 tới
  canvas là 27/74 ms qua WebCodecs và 27/44 ms qua MediaSource. AV1 `balanced`
  đạt 29/43 ms và 32/45 ms tương ứng. Chrome của máy thử thiếu bộ giải mã
  HEVC nên chưa xác minh phát H.265 trong trình duyệt.
- Đạt fmt, Clippy Linux và Windows GNU, 165 test Rust và 293 test Node.
  Đã kiểm tra kiểu trên Linux ARM64 musl và riêng thư viện `nanocodec` trên
  Windows MSVC x64/ARM64. Chưa chạy thực tế trên Windows hoặc điện thoại.
- `./winmng` là bản static PIE 28.117.896 byte, chạy độc lập với Remote,
  Shell, CSS và JS nhúng đúng mã nguồn. Binary từ Cargo, bản đã chép và
  tiến trình trên cổng 8767 khớp SHA-256. Trang đăng nhập, CSS và JS trả
  HTTP 200. Cấu hình tạm giữ nguyên. Đã thử Shell chia sẻ với 12 đăng nhập,
  chuyển quyền điều khiển, kết nối lại và thu hồi đủ 128 chỗ.

## Remote chụp X11 và mã hoá H.264 trực tiếp trên CPU — 2026-12-14

- `remote_linux.rs` và `remote_x11_capture.rs` chụp ảnh theo yêu cầu qua X11,
  đọc thẳng vào bộ đệm ảnh hoặc hai dòng khi thu nhỏ. Hỗ trợ Xauthority,
  nhiều màn hình, con trỏ XFIXES và giới hạn thời gian mở/đọc kết nối.
- `remote_h264.rs` dùng `rusty_h264` trong binary cho Linux và Windows.
  Preset `fast` là mặc định, `balanced` ưu tiên nén. Dùng lại các mặt phẳng
  I420, chỉ chuyển màu các cặp dòng thay đổi và bỏ qua ảnh trùng trước khi
  mã hoá. Không chờ khung tương lai. Đệm cạnh lẻ và giữ kích thước hiển thị.
- `backend.rs` đợi ACK bằng semaphore, lấy ảnh mới khi có chỗ và không khởi
  tạo lại kết nối chụp khi chỉ đổi FPS. `remote_codec.rs` ưu tiên `rust-h264`
  và nhận cả lựa chọn libx264 cũ. Chỉ dò bộ mã hoá ngoài và bật chụp DRM
  qua FFmpeg khi đặt `WINMNG_FFMPEG=1`.
- `monitor.html` hiển thị **H.264 · CPU** tại mục mã hoá. Trước đây server
  lọc encoder qua FFmpeg, sau đó trình duyệt lọc tiếp qua WebCodecs. Nay
  trình duyệt thử MediaSource nếu thiếu WebCodecs, kể cả trên HTTP qua IP.
  Máy xem không có bộ giải mã phù hợp sẽ thấy lý do chuyển sang JPEG.
- `tests/native_remote_smoke.cjs` đo 40 lần cuộn văn bản trong Xvfb 640×480,
  trần 60 FPS, chất lượng 70, trên loopback. Với `NATIVE_REMOTE_BENCH=1`,
  H.264 dùng trung bình 2.609 byte mỗi lần cập nhật so với JPEG 106.767 byte
  (giảm 97,6%). Khung đầu tương ứng 116.497 và 113.167 byte. Từ lệnh vẽ đến
  khi nhận đủ gói H.264, trung vị 20,3 ms và p95 28,4 ms. Kết quả chỉ áp
  dụng cho mẫu này, không tính header, không so khớp chất lượng cảm nhận.
- Với `NATIVE_REMOTE_BENCH=ack`, giữ ACK thêm 200 ms mỗi lần rồi đo từ lúc
  gửi ACK tới khi nhận gói. H.264 bản cũ dùng FFmpeg và libx264 mất 26,3 ms
  trung vị, p95 58,4 ms và trung bình 71.328 byte. Bản Rust đạt 11,7 ms,
  p95 16,0 ms và 2.609 byte. Kiểm tra dấu màu sau khi giải mã từng ảnh.
- `NATIVE_REMOTE_BENCH=browser` mở trang Remote nhúng trong Chrome Linux,
  kiểm tra 40 lượt cuộn từ lệnh vẽ X11 đến lúc đọc đúng điểm ảnh trên canvas.
  WebCodecs đạt trung vị 23 ms và p95 33 ms. Khi tắt `VideoDecoder` để thử
  MediaSource, các số đo tương ứng là 26 ms và 35 ms ở lượt chạy cuối.
  Máy chủ thử nghiệm dùng đường dẫn chặn và ghi nhận mọi lần gọi FFmpeg.
  Không có lần gọi nào. Công cụ kiểm tra dùng FFmpeg riêng để giải mã đối chiếu.
- X11 trực tiếp và qua relay đều chạy được bốn luồng chụp. Khi desktop đứng
  yên, H.264 không gửi lại ảnh. Hai lần đổi vùng 32×32 trên nền đơn sắc tốn
  133 và 29 byte sau ảnh đầu 1.712 byte. Đã kiểm tra đổi preset, đổi chiều
  rộng 64→65→64, chặn TCP video 6 giây và điều khiển trên kết nối riêng.
- Đạt fmt, Clippy trên Linux và Windows GNU, 164 test Rust và 285 test Node.
  Một bài PTY hết thời gian khi chạy đồng thời với build, cả bộ đạt khi chạy
  lại với hai luồng test. Đã kiểm tra kiểu Linux ARM64 musl và riêng thư viện
  mã hoá cho Windows MSVC x64/ARM64. Chưa chạy Windows hay điện thoại thật.
- Release Linux x64 musl static PIE 11.840.360 byte đã chạy độc lập. Kiểm tra
  HTML Remote/Shell, CSS và JS nhúng khớp mã nguồn. Tiến trình xem thử trên
  cổng 8767 khớp SHA-256 với `./winmng` và bản Cargo. Trang đăng nhập, CSS,
  `settings.js` và `navigation.js` trả HTTP 200, cấu hình tạm giữ nguyên.

## Shell nhập chung và Remote Desktop phản hồi nhanh hơn — 2026-12-14

- `src/features/shell/backend.rs` cho phép mọi kết nối đã đăng nhập cùng gõ
  vào một PTY. Bỏ trần 8 kết nối mỗi tab, giữ 128 kết nối chung và 32 PTY.
  Một luồng ghi riêng mỗi PTY nhận tối đa 16 gói chờ, ghi liền từng gói để
  giữ nguyên UTF-8. Máy đang dán vẫn đọc được tiến độ và có thể rời phiên.
- `shell.html` thêm **Tham gia**, **Rời**, số kết nối và **Vừa với máy này**.
  Một máy đặt kích thước, trả lời truy vấn xterm và có quyền kết thúc phiên.
  Khi máy này rời đi, máy tham gia sớm nhất còn lại tiếp quản. Đóng thông thường
  kiểm lại số kết nối dưới khóa để bảo vệ người vừa vào. Kết thúc cho tất cả
  cần xác nhận. Sửa lỗi đóng nhanh xterm và lỗi gõ Telex khi Linux thiếu locale.
- `WMC1` bổ sung `shared_input`, `participants`, `output_start`. Dùng
  `output_from` để nối lại theo byte, tránh lặp đầu ra. Máy đọc chậm có thể
  nhận lại tối đa 80.000 byte UTF-8 trên cùng kết nối, kể cả phần cuối sau khi
  PTY thoát. Nếu có khoảng trống, báo cho người dùng và thoát chế độ bắt chuột
  hoặc màn hình phụ trước khi vẽ tiếp. Giữ màn hình cuối để đọc và sao chép.
- Hộp **Chọn văn bản** trong Shell hỗ trợ sáng/tối và sao chép cả nội dung hoặc
  vùng chọn. Ghép các dòng bị ngắt theo chiều rộng xterm và giữ xuống dòng thật.
  Nếu trình duyệt chặn clipboard, giữ vùng chọn để sao chép thủ công.
- `src/features/monitor/`, `src/config.rs` nâng lên 4 luồng chụp đồng thời,
  cho đặt 1–120 FPS, giữ tỷ lệ và không phóng lớn khi chọn độ phân giải tối đa.
  Hai khung JPEG/video có thể chờ xác nhận. Raw giữ một khung cả khi đổi từ
  JPEG trên cùng socket. Client cũ mặc định một khung. Tái sử dụng bộ đệm X11,
  đọc tiếp khi chờ ACK, giảm sao chép vùng thay đổi và đợi pipe FFmpeg bằng poll.
- `monitor.html` thêm ba cấu hình nhanh, FPS và băng thông thực đo, tìm lại
  màn hình, thông báo kết nối và điều chỉnh chất lượng trên luồng hiện tại.
  JPEG/Raw khởi động song song với dò codec. Chờ kiểm tra cấu hình video đã lưu,
  bỏ kết quả dò cũ và giới hạn thời gian chờ WebCodecs. Phân biệt lỗi tải danh
  sách với máy chưa có màn hình. Dùng giá trị FPS, tỷ lệ, chất lượng và độ phân
  giải mới nhất nếu người dùng đổi trong lúc mở WebSocket. Tải lại Remote khi
  trình duyệt khôi phục trang đã đóng socket từ bộ nhớ đệm lịch sử.
  `static/settings.js` giới hạn thời gian tải/lưu và tránh ghi đè lựa chọn
  **Chỉ xem** mới bằng phản hồi cũ.
- Kiểm tra cục bộ đạt fmt, Clippy `-D warnings`, 159 test Rust và 281 test Node.
  Thử Shell với 12 lượt đăng nhập độc lập cùng gửi tổng cộng 288 KiB vào một
  PTY. Các bài thử dán 48 KiB khi PTY chưa đọc, thu hồi 128 kết nối, nhận đủ
  2 MiB đầu ra và ngắt bằng Ctrl+C đều đạt.
- Chromium trên Linux đã kiểm tra tham gia lại, nối lại sau khi mất kết nối,
  sao chép dòng dài và vùng chọn, Telex, `htop`, **Chỉ xem**, cử chỉ và khôi
  phục Remote sau khi mô phỏng Quay lại. Kiểm tra bố cục ở 6 chiều rộng từ
  320 đến 1280 px với giao diện sáng/tối, tiếng Việt và tiếng Anh.
- Trên X11 cục bộ, 4 luồng chụp chạy đồng thời. Sau khi tiếp tục xác nhận khung
  hình, máy xem nhận ảnh mới sau 25 ms trực tiếp và 52 ms qua relay. Độ trễ
  thao tác p95 tương ứng là 4,6 và 4,9 ms (24 mẫu mỗi đường). Khi chặn luồng
  hình TCP trong 6.025 ms, thao tác vẫn đến sau 25–27 ms ở cả hai đường.
  Đây là kết quả đo trên máy thử. FPS thực tế phụ thuộc phần cứng và mạng.
- FFmpeg giải mã được H.264, H.265 và AV1. Chromium WebCodecs đã chạy H.264
  và AV1, trình duyệt thử nghiệm không hỗ trợ H.265. Windows GNU mới kiểm
  tra kiểu. Chưa chạy Windows/ConPTY, GPU và bàn phím Android trên máy thật.
- Release Linux x64 musl static PIE đã bỏ symbol, 11.123.304 byte. Bài thử
  chạy độc lập đạt. HTML Shell/Remote, `style.css` và `settings.js` nhúng
  khớp từng byte với mã nguồn. Khởi động lại `./winmng` trên cổng 8767 bằng
  thư mục dữ liệu tạm cũ, xác nhận cấu hình giữ nguyên, tiến trình khớp bản
  release và trang đăng nhập cùng các tệp CSS/JS trả HTTP 200.

## Tab module cố định, cấu hình QEMU và màn hình relay 404 — 2026-12-13

- Module là liên kết tab cố định trong drawer, giữ thứ tự từ server; bỏ
  tay nắm kéo/sắp xếp, nút gỡ cạnh tab, nút thêm tab trùng Store và nút
  quay về Modules. Store vẫn là tab riêng; gỡ trong Store/Cấu hình. Giữ
  chỉnh chiều rộng drawer, nhãn Unicode và đường dẫn trực tiếp/relay.
- `app_module_detail.html`: mở GUI riêng, giữ iframe khi chuyển tab;
  đồng bộ draft giữa GUI/Cấu hình để giá trị cũ không ghi đè thay đổi.
  Backend báo GUI thiếu/quá lớn/đường dẫn lỗi trước khi mở iframe; tự mở
  Cấu hình với hướng dẫn sửa gói. Manifest cũ thiếu schema vẫn chỉnh được
  tối đa 256 giá trị primitive đã lưu, giữ null/object. Thêm GUI route alias
  `/module_store/{id}/gui_frame`, giữ route/API cũ.
- QEMU 1.0.1 và catalog: đủ 19 trường CPU/RAM/đĩa/thiết bị trong manifest.
  GUI dùng `/ws/modules/qemu`, relay cho phép endpoint giới hạn này; URL
  WS cũ được chuẩn hóa khi chuyển HTML. Bản cũ tái hiện HTTP404 ở handshake,
  bản mới hiển thị VM và nhận phím qua outbound relay. Không nhúng/tự cài module.
- QEMU GUI gộp paste/IME thành gói tối đa 32 KiB, giới hạn 4096 ký tự;
  tránh burst làm đầy hàng đợi tunnel và ngắt màn hình. Flush đồng bộ giữ
  thứ tự và không gửi dữ liệu cũ vào socket mới. GUI 1.0.0 cần cập nhật gói
  để nhận sửa paste; kiểm URL cũ dùng GUI mới với URL được thay trong dữ liệu tạm.
- Kiểm cục bộ: fmt, Clippy -D warnings, 157 test Rust tuần tự, 260 test
  Node; build release GNU/x64 musl. Standalone và Store API cả hai đạt;
  Chromium Store GNU trực tiếp/relay và musl trực tiếp đạt, gồm QEMU GUI,
  lưu RAM, GUI thiếu vẫn sửa cấu hình. Đã xem ảnh tab/GUI/Cấu hình.
- QEMU thật: GNU kiểm TCG x86_64/aarch64/ppc/ppc64, auth/giới hạn viewer/
  cleanup. Chromium GNU trực tiếp/relay/URL WS cũ và musl relay đạt framebuffer,
  phím đổi màu guest, pointer, IME ASCII, reconnect/fullscreen và tắt VM.
  Browser dùng asset thật qua file fixture/bridge tới HTTP/WS có xác thực;
  chưa kiểm Android vật lý, Windows/ARM manager runtime hay tăng tốc GPU.
- Chép musl static PIE stripped ra `./winmng` ngoài Git, restart preview
  cùng root tạm `/tmp/fmngweb-build-preview-g6Py8I/data`, PID 1484656 tại
  `http://127.0.0.1:8767`. Login/CSS/navigation HTTP200, hash release/copy/
  process trùng nhau; config/password/ID tạm giữ nguyên, không đổi dữ liệu thật.

## Module Store: repo thiếu index.json và file GUI đi kèm — 2026-12-13

- `src/features/modules/store.rs`: thư mục HTTP/GitHub root/tree thử
  `index.json`, `manifest.json`, rồi `modules/index.json` khi file trước
  trả 404/410; catalog lỗi vẫn báo lỗi. URL index thiếu cũng thử manifest
  cùng thư mục. Theo base cuối sau redirect, kể cả thư mục có dấu chấm.
- JSON package tải entry, GUI ngoài/default gui.html và danh sách `files`
  trước khi swap; encode tên Unicode/dấu nháy/#/% đúng, giới hạn 64 file
  và tổng 128 MiB, chặn traversal/metadata/path xung đột. Entry Unix có
  quyền chạy. File thiếu hủy cài/cập nhật và dọn stage, giữ config/data.
- Thêm `modules/index.json` chỉ liệt kê QEMU nguồn, tải đủ gui.html; không
  nhúng hoặc tự cài module. README chung/module/QEMU ghi cách dùng nguồn,
  giới hạn và SHA JSON chỉ kiểm manifest; ZIP hash bao gồm toàn bộ gói.
- Hai agent kiểm độc lập và bổ sung regression API/Chromium. Release cũ
  thất bại đúng tại repo không index; GNU và x64 musl mới đạt store API
  (QEMU nguồn, GUI byte-for-byte, action, update/rollback/cleanup), standalone;
  GNU đạt ZIP package và Chromium Store trực tiếp/relay, musl đạt Chromium
  trực tiếp. Fmt, Clippy -D warnings, 156 test Rust tuần tự và 252 test
  Node đều đạt; hai release đã build/chạy. Musl static PIE stripped.
- Chép musl mới ra ./winmng ngoài Git, restart preview cùng root tạm
  `/tmp/fmngweb-build-preview-g6Py8I/data`, HTTP200 tại
  `http://127.0.0.1:8767`, PID 2887520. Hash process/release/copy khớp,
  config/auth/identity tạm giữ nguyên. Repo thử tạm tại
  `http://127.0.0.1:35641/qemu/`: index404, manifest/GUI200.
- Browser dùng client nhúng thật qua fixture file và bridge HTTP có xác
  thực; chưa kiểm Android/Windows/ARM runtime hoặc repo GitHub bên ngoài.
  Không dùng dữ liệu thật hay thay đổi server cũ ở cổng 8765.

## Review độc lập: theme/ngôn ngữ trang login — 2026-12-13

- Chỉ review dòng dash đầu UTODO về theme sáng/tối và vị trí ngôn ngữ
  dưới phải; đọc diff 2a3b224..db597f5, chia agent audit production và
  chạy Rust. Không thấy blocker production, không nhận tác vụ kế tiếp.
- Đã kiểm cục bộ: fmt, Clippy -D warnings, 155 test Rust tuần tự,
  251 test Node không skip; build release GNU/x64 musl, standalone và
  Chromium public UI 72 tổ hợp trên cả hai binary đều đạt. Đã xem ảnh
  login desktop tối và setup tiếng Việt mobile; musl stripped static
  PIE không có INTERP. Không sửa client hay dữ liệu người dùng.
- General HTTP browser smoke GNU đạt toàn bộ, gồm login/cookie, asset
  nhúng, process windows, tên file Unicode và PTY. Musl thử cùng suite
  timeout CDP Page.navigate trước login; không ghi nhận suite đó đạt.
  Môi trường Chromium vẫn có lỗi navigation không ổn định; phân biệt
  với kiểm file fixture và HTTP/API thành công.
- Kiểm HTTP GNU riêng bằng script tạm đạt setup/login/logout, cookie
  200/401, theme/ngôn ngữ qua reload/settings, nhấn chuột/cảm ứng/bàn
  phím, giữ password/confirm và vị trí nút trên viewport hẹp. Các lượt
  Chromium sau đó có lúc đứng ở about:blank trước assertion; không
  thêm suite mới không ổn định vào repository. Không cần sửa production.
- Restart preview bằng đúng release musl được review tại
  http://127.0.0.1:8767, PID 2582279, cùng root tạm
  /tmp/fmngweb-build-preview-g6Py8I/data. Login/CSS/public.js/settings.js
  HTTP200, nội dung asset khớp source, SHA process/release/./winmng trùng
  nhau; config/password/ID tạm không đổi. Không dùng dữ liệu thật.

## Login: nút sáng/tối và ngôn ngữ ở góc dưới phải — 2026-12-13

- Worker chỉ nhận dòng dash đầu UTODO về theme/ngôn ngữ trang login;
  giữ nguyên toàn bộ UTODO cho reviewer, không lấy tác vụ tiếp theo.
  Checkpoint triển khai 20b1669, kiểm thử ban đầu adf5429.
- src/ui/login.html, login.css: thêm nút sáng/tối cạnh select ngôn
  ngữ ở dưới phải; giữ form cũ rộng 350px và ở giữa trên màn hình đủ cao.
  Grid dành chỗ cho cụm nút 44px, chừa safe-area; viewport thấp cuộn được
  và không chồng lên form. Form nhỏ vừa màn hình 320px. Nút có type, nhãn
  dịch và aria-pressed; nằm sau form trong thứ tự Tab. Không đổi API/auth.
- src/ui/public.js: dùng WinMNGSettings/localStorage hiện có; đồng bộ
  trạng thái nút khi tải, đổi theme qua API hoặc tab khác. Giữ mật khẩu/
  confirm đang nhập, không gửi form khi đổi lựa chọn. README ghi cách dùng.
- Agent độc lập audit production và browser test, không thấy blocker.
  tests/login_preferences.test.cjs: bốn test cho khôi phục/lưu theme,
  cross-tab/clear storage, bản dịch, storage bị chặn và giữ input; cả bốn
  thất bại khi dùng public.js trước sửa, đạt trên bản mới.
- tests/public_ui_browser_smoke.cjs: thêm chế độ nhận release binary,
  lấy trang setup/login/wrong-password/error và mọi asset nhúng qua HTTP
  thật từ root tạm; chạy giao diện trong fixture file cùng đường dẫn để
  lưu lựa chọn đúng. Đạt 72 tổ hợp ba form, sáu viewport (kể cả 320×240),
  hai ngôn ngữ/hai theme: vị trí dưới/phải, không chồng/tràn, hit test,
  bấm chuột/cảm ứng thật và bàn phím, persistence, giữ input, submit recovery.
  Đã xem ảnh desktop dark và setup mobile. Binary trước sửa thất bại do
  thiếu cụm nút, xác nhận regression nhận ra giao diện cũ.
- Đã chạy cục bộ: fmt, Clippy -D warnings, 155 test Rust tuần tự, 251
  test Node không skip; build release GNU và x64 musl; standalone và
  Chromium public UI nói trên đạt trên cả hai binary. Musl stripped static
  PIE không có interpreter. General HTTP browser smoke thử lại dừng mã 143
  trước assertion login; không ghi nhận suite đó đạt. Fixture file không
  kiểm browser HTTP auth/navigation hoặc bàn phím Android vật lý; chưa
  kiểm Windows/ARM runtime hay hosted CI trong lượt này.
- Chép musl mới ra ./winmng ngoài Git, restart preview cùng root tạm
  /tmp/fmngweb-build-preview-g6Py8I/data tại http://127.0.0.1:8767,
  PID 2460764. Login/CSS/public.js/settings.js HTTP200, hash process khớp
  release/copy; config/password/ID tạm không đổi. Không dùng dữ liệu thật.
  STATUS gộp dưới 100 dòng ghi DONE, giới hạn và lệnh kiểm chứng.

## Review độc lập: dọn file thừa và khe navbar mobile — 2026-12-13

- Chỉ review dòng dash đầu UTODO về dọn phần/file thừa và bố cục mobile;
  đọc diff worker 3c0be18..fd71d5c, chia agent audit CSS và shell viewport.
  Không thấy blocker: CSS bị bỏ không có consumer, archive z chỉ chứa
  binary Windows cũ; giữ client, module và dữ liệu người dùng.
- Commit bd81745 tăng độ tin cậy tests/mobile_layout_browser_smoke.cjs:
  dismiss dialog lỗi API của fixture trước khi thử, kiểm hit target và
  chạm CDP thật để mở/đóng drawer/appearance. Xterm thực với visualViewport
  giả lập bàn phím/zoom/pan/reset/xoay giữ nội dung trên thanh phím, thanh
  phím bám vùng nhìn thấy và focus IME không mất. Không cần sửa client thêm.
- GNU/musl đều đạt 144 tổ hợp sáu trang, kích thước/ngôn ngữ/theme và kiểm
  shell bổ sung. Control dùng CSS trước sửa thất bại 120 assertion navbar
  với top=6/10px, xác nhận regression bắt đúng khoảng hở. Đã xem ảnh render.
- Reviewer chạy fmt, Clippy -D warnings, 155 test Rust tuần tự, 247 test
  Node không skip; build release GNU/x64 musl, standalone cả hai binary,
  HTTPS/WSS và relay GNU đều đạt. Musl stripped static PIE, không có
  interpreter/NEEDED. General HTTP browser smoke thử lại vẫn timeout CDP
  Page.navigate trước login; không ghi nhận suite này đạt. Fixture bố cục
  dùng client nhúng thật, tắt API/WS; chưa kiểm Android vật lý, Windows/
  ARM runtime hoặc hosted CI trong review này.
- Restart preview bằng musl đã review tại http://127.0.0.1:8767, PID
  2213467, cùng root tạm /tmp/fmngweb-build-preview-g6Py8I/data;
  login/CSS/settings/navigation HTTP200, SHA process/release/./winmng khớp.
  Config tạm giữ nguyên từng byte; password/ID vốn vắng vẫn vắng. Không
  dùng dữ liệu thật. STATUS dưới 100 dòng ghi DONE; chỉ bỏ đúng dòng đã
  hoàn tất khỏi UTODO, không sửa/reorder nội dung khác hoặc lấy việc sau.

## Mobile: bỏ khe trên navbar và dọn output cũ — 2026-12-13

- Worker chỉ xử lý dòng `- ` đầu UTODO về dọn phần/file thừa và bố cục
  mobile; giữ nguyên UTODO cho reviewer, không lấy tác vụ tiếp theo.
- `static/style.css`: bỏ margin trên navbar chung (6px ở điện thoại,
  10px ở màn hình rộng), góc trên vuông và mobile không bo góc; giữ
  nguyên shell viewport/IME và cấu trúc client. Xoá CSS `.close` và
  `.terminal-wrapper` không còn consumer. Xoá root `z` là ZIP 9,1 MiB
  chỉ chứa binary Windows cũ, thêm `/z` vào ignore; dọn core dump
  được sinh ra. Không xoá client, module hoặc dữ liệu người dùng.
- `tests/mobile_layout_browser_smoke.cjs`: lấy sáu trang và toàn bộ
  CSS/font/script nhúng từ release có xác thực, chạy Chromium qua
  fixture file bảo mật. Tái hiện bản cũ top=6/10px; bản GNU và musl
  mới đạt 144 tổ hợp màn hình/ngôn ngữ/theme, không tràn ngang hoặc
  chồng navbar, nút vừa khung; drawer/dialog mở đóng và vừa viewport.
  README thêm lệnh chạy. Fixture tắt API/WS, không coi là test các
  giao thức hoặc bàn phím Android thật.
- Kiểm chứng cục bộ: fmt, Clippy -D warnings, 155 test Rust tuần tự,
  247 test Node không skip; release GNU và x64 musl, standalone và
  Chromium nói trên cả hai binary; GNU HTTPS/WSS và relay đều đạt.
  Musl stripped static PIE không interpreter/NEEDED. Chưa test
  Android vật lý, Windows/ARM runtime hoặc CI trong lượt này.
- Chép musl mới ra `./winmng` ngoài Git và restart preview cùng root
  tạm tại `http://127.0.0.1:8767`, PID 2098090; login/CSS/settings/
  navigation HTTP200, hash process/release/copy trùng nhau, cấu hình/
  mật khẩu/ID tạm giữ nguyên. STATUS dưới 100 dòng ghi lệnh kiểm tra.
  Checkpoint: `62b254a`, `530f51d`.

## Remote: View only và con trỏ chỉ xem — 2026-12-13

- Worker chỉ xử lý dòng `- ` đầu UTODO: đổi nút cho phép điều khiển trong
  Settings của Remote thành **View only / Chỉ xem**. Giữ nguyên toàn bộ
  UTODO cho reviewer; không lấy tác vụ tiếp theo. Các checkpoint triển khai:
  `fdd7c37`, `5ed805b`, `2e36d55`.
- `src/features/monitor/monitor.html`: toggle bật tương ứng
  `allow_input:false`, mặc định chỉ xem; giữ nguyên config/API/prefs cũ.
  Con trỏ chỉ xem 12×16 px có gạch chéo nhỏ bên dưới cho chuột và cảm ứng,
  thay cho con trỏ điều khiển 17×23 px. Nhấc ngón tay vẫn giữ con trỏ;
  zoom/Fit tiếp tục hoạt động cục bộ. `README.md` ghi rõ tuỳ chọn mới.
- Chặn input ngay khi bật, chỉ mở lại sau lưu thành công; lỗi lưu trả về
  trạng thái đã xác nhận và hiện lỗi. Huỷ input chờ HTTP/WS theo thế hệ,
  reset composition/modifier/repeat và gesture; chặn gửi clipboard trong
  client, huỷ write đang chờ. Không để phản hồi GET cũ đổi lựa chọn mới.
  Socket đóng để server nhả nút; HTTP fallback gửi riêng cleanup mouseup
  trước mọi PUT settings, kể cả khi đồng thời kéo slider chất lượng.
- `tests/remote_view_only.test.cjs`: 14 regression cho inverse/default,
  pending/failure, GET cũ, input chờ, IME, drag và thứ tự release/settings.
  Hai fixture queue/IME cũ khởi tạo rõ chế độ điều khiển.
  `remote_view_only_browser_smoke.cjs` dùng toàn bộ client và asset nhúng
  của binary trong trang file bảo mật; Chromium gửi GET/PUT qua bridge
  tới API thật dùng root tạm, kiểm toggle thật, lưu, lỗi, chuột/touch,
  kích thước/gạch chéo, clipboard gate, zoom và HTTP input 403.
- Kiểm chứng source cuối: fmt, Clippy `-D warnings`, **142 test Rust**
  tuần tự và **205 test Node** đều đạt. Release GNU đạt Chromium nói trên,
  standalone, HTTPS/WSS và native X11 input/Unicode/clipboard, hai controller
  độc lập, disconnect release và input khi video nghẽn sáu giây. Không
  thay đổi dữ liệu thật. Release musl cuối cũng đạt Chromium/standalone và
  native X11 qua outbound relay; ELF static PIE stripped không có
  interpreter/NEEDED. Chép bản musl ra `./winmng` ngoài Git, restart preview
  tại `http://127.0.0.1:8767`, PID 125719, cùng root tạm; login/CSS/settings
  JS HTTP 200, hash process khớp release và config tạm giữ nguyên.
- Giới hạn: browser fixture dùng trang file và bridge cho API settings;
  không khẳng định đã hết lỗi HTTP navigation Chromium của môi trường.
  Chưa chạy Android thật, Windows/ARM64 hoặc CI đa target trong lượt này.

## Review Remote: chất lượng GPU, đổi kích thước và WebCodecs thật — 2026-12-13

- Reviewer chỉ xử lý dòng encoder CPU/GPU/preset đầu UTODO; review diff,
  chia agent độc lập cho backend, browser và lỗi GPU. Giữ thay đổi
  UTODO/BLOCKED có sẵn từ lượt trước ngoài các commit review.
- `remote_codec.rs` (`071ad60`): QSV/VAAPI không nhận global_quality bằng
  0 ở quality98–100 vì FFmpeg dùng đó làm giá trị chưa chỉ định; giữ mức
  tối thiểu 1. Regression bao phủ cả ba codec; NVENC/AMF giữ QP0 hợp lệ.
- `backend.rs` (`23d9213`): bỏ encoder đang đệm khi kích thước lẻ chuyển
  sang JPEG để lúc trở về kích thước chẵn bắt đầu bằng keyframe mới. Test
  `NATIVE_REMOTE_RESIZE=1` dùng grim giả trong thư mục tạm, FFmpeg và WS
  thật; tái hiện lỗi ở release cũ và đạt sau sửa (64→65→64, decode độc lập).
- `monitor.html` (`0c37b47`): đặt optimizeForLatency cho VideoDecoder.
  Chromium thật trước sửa giữ frame đầu mà server đang chờ ACK, gây
  watchdog/JPEG sau 5 giây; sau sửa H.264 và AV1 xuất key/delta ngay.
  `NATIVE_REMOTE_WEBCODECS=1` lấy client nhúng từ `/monitor` của binary,
  thử DOM encoder/preset/lưu lựa chọn và decode từng payload capture thật
  trong trang file bảo mật, kiểm pixel/canvas/ACK từng frame. H.265 bị
  browser hiện tại từ chối đúng theo capability. Test release cũ thất bại.
- Chín tổ hợp GPU NVENC/QSV/VAAPI trên host VMware không có encoder khả
  dụng trả lỗi sau 0,77–1,14 giây; không còn capture/encoder child process
  sau từng lần, reconnect JPEG phục hồi desktop thật. Không coi đây là
  bằng chứng encode GPU thành công. README ghi preset CPU chậm trên màn
  hình lớn có thể vượt giới hạn thời gian/hàng đợi và cần chọn nhanh hơn.
- Kiểm chứng cuối: fmt, Clippy -D warnings, **142 test Rust**, **191 test
  Node** không skip, build release GNU/x64 musl, standalone cả hai, HTTPS,
  resize cả hai, Chromium WebCodecs trực tiếp GNU và qua relay musl đều
  đạt. Full native X11 musl đạt input/Unicode/clipboard, controller độc
  lập và input khi video nghẽn 6 giây. ELF musl stripped static PIE không
  có interpreter/NEEDED. Windows GNU chỉ type-check với hai cảnh báo cfg
  import cũ; chưa chạy Windows/ARM64 hay GPU encode vật lý.
- Chrome HTTP navigation toàn trang vẫn kẹt trước assertion do môi trường;
  test file bảo mật kiểm decoder/DOM thật từ client nhúng cùng payload WS
  thật, không khẳng định full HTTP browser smoke đã đạt.
- Đã thay preview bằng musl cuối tại `http://127.0.0.1:8767`, PID 3980714,
  cùng root tạm; login/CSS/settings JS HTTP200, SHA process trùng release
  và `./winmng`, hash config giữ nguyên. Ghi DONE trong STATUS dưới 100
  dòng và bỏ đúng dòng encoder đầu UTODO; không dùng dữ liệu thật, không
  nhận tác vụ kế tiếp. Giữ diff installer/BLOCKED có sẵn ngoài commit.

## Remote: encoder CPU/GPU và preset theo encoder — 2026-12-13

- Worker chỉ xử lý dòng `- ` đầu hiện tại của UTODO: mở rộng encode
  Remote Desktop. Giữ nguyên thay đổi UTODO/BLOCKED có sẵn từ đầu lượt;
  không lấy tác vụ kế tiếp. Chia agent theo codec, client, native test và
  review độc lập. Checkpoint: `0e8aa3c`, `cd67283`, `795d86b`.
- `src/features/monitor/remote_codec.rs`: giữ CPU H.264/H.265/AV1 qua
  libx264/libx265/libaom-av1, thêm NVENC, QSV, AMF và Linux VAAPI. Capability
  kèm thiết bị, preset chuẩn và mặc định. Encoder/preset được allowlist;
  VAAPI chỉ dò giới hạn render node, dùng preset driver mặc định vì dải
  tốc độ phụ thuộc driver. Không thêm dependency; giữ giới hạn process,
  luồng, pipe và hàng đợi.
- `backend.rs`: truyền encoder/preset có giới hạn qua WebSocket/proxy,
  reset lựa chọn không tương thích khi đổi codec, thay encoder khi đổi
  preset và gửi metadata encoder/preset thực tế từng frame. `monitor.html`
  thêm hai select, lưu trong browser, Auto chọn encoder đầu tương thích
  WebCodecs. Lỗi encoder/decoder chuyển JPEG và hiển thị lý do.
- Sửa renderer từ chối delta sau frame trước đã giải mã; chỉ yêu cầu
  keyframe lúc khởi tạo decoder hoặc đổi cấu hình/kích thước. Sửa CRF0
  không hợp baseline H.264 ở quality98–100 và deadlock mutex khi writer
  nghẽn nhận lỗi encoder. README cập nhật điều kiện CPU/GPU và preset.
- `tests/remote_encoder.test.cjs`: 11 regression về capability nhiều
  encoder, preset, lưu/khôi phục/reset, profile browser, JPEG fallback
  và key/delta/ACK. Rust chạy thật **32 tổ hợp preset/chất lượng CPU**,
  kiểm key/delta/timestamp, thu hồi process và lỗi writer có giới hạn.
  `native_remote_smoke.cjs` thêm chế độ codec: encode X11 thật 640×480,
  giải mã độc lập FFmpeg cả ba codec, đổi preset trong cùng socket, từ
  chối preset sai và phục hồi JPEG, trực tiếp và qua relay.
- Kiểm chứng cuối: fmt, Clippy `-D warnings`, **141 test Rust**, **191
  test Node** không skip, release GNU/x64 musl, standalone cả hai binary,
  HTTPS/WSS và codec X11 trực tiếp/relay cả hai binary đều đạt. Full X11
  input/Unicode/clipboard/backpressure đạt trên release đầu cùng lượt;
  input vẫn đáp ứng khi video TCP nghẽn sáu giây. ELF musl static PIE
  stripped, không có interpreter/NEEDED; binary giữ ngoài Git.
- Windows GNU chỉ type-check, còn hai cảnh báo cfg import có sẵn. Browser
  smoke và source-controls smoke timeout CDP Page.navigate trước assertion;
  chưa xác nhận WebCodecs browser thật, GPU phần cứng hoặc Windows/ARM64
  runtime. GPU capability chỉ là hỗ trợ được biên dịch trong FFmpeg.
- Release musl mới chạy ở `http://127.0.0.1:8767`, PID 3671633, cùng root
  tạm `/tmp/fmngweb-build-preview-g6Py8I/data`; login/CSS/settings JS 200,
  SHA process trùng release/`./winmng`, config tạm giữ nguyên. Không sửa
  dữ liệu thật. STATUS gộp dưới 100 dòng và giữ blocker MSI cũ.

Tài liệu này ghi lại yêu cầu của chủ dự án và các thay đổi đã làm để agent tiếp theo có thể tiếp tục mà không phải suy đoán. Chi tiết quy tắc làm việc nằm trong `AGENTS.md`; lệnh chạy nằm trong `README.md`.

## Review installer: output Linux và quyền executable service — 2026-12-13

- Reviewer chỉ kiểm tra dòng `- ` đầu UTODO; đọc diff và chia ba agent
  Linux/MSI/workflow-SCM. Giữ nguyên UTODO vì tác vụ **chưa sẵn sàng**.
- `installer/linux/package.sh`, `tests/linux_installer.test.cjs`, commit
  `123251b`: từ chối output là thư mục. Trước đó `mv` đưa file staging
  tên ngẫu nhiên vào thư mục và báo thành công sai đường dẫn. Regression
  kiểm tra lỗi và không để archive trong thư mục đích; 13 test Linux đạt.
- Phát hiện blocker MSI: `Product.wxs` chạy executable từ `INSTALLFOLDER`
  tuỳ chọn dưới LocalSystem; `UI.wxs` cho chọn thư mục bất kỳ và chỉ
  `DATADIR` có PermissionEx. Thư mục executable có quyền ghi cho user thường
  có thể cho phép thay binary service. Đối chiếu source và bảng quyền MSI
  đã compile; chưa thử khai thác trên Windows native. Program Files với
  quyền mặc định tránh trường hợp này. Cần chặn root không an toàn bằng
  kiểm tra quyền/owner/quyền thay thư mục từ parent và test user thường;
  kiểm tra thêm owner/child ACL của DATADIR có sẵn. Không tự đổi ACL/owner
  hàng loạt trên thư mục dữ liệu người dùng để né vấn đề.
- Kiểm chứng trực tiếp: fmt, Clippy `-D warnings`, **137 test Rust** tuần tự,
  **180 test Node** không skip, release GNU/x64 musl, standalone cả hai,
  HTTPS/WSS, relay, actionlint và diff check đạt. Windows GNU chỉ type-check,
  còn hai cảnh báo import cfg có sẵn. Browser smoke thử lại vẫn timeout
  CDP `Page.navigate` trước UI, không khẳng định pass.
- Linux x64 thật đóng gói/check/cài vào path Unicode/nháy/semicolon/dollar,
  so byte/mode và chạy standalone HTTP/API đạt; agent độc lập xác minh giữ
  dữ liệu. Fixture chính `/tmp/winmng-review-final-3yrsk9ob`. ELF musl không
  có interpreter/NEEDED. Chưa có native Windows/ARM64 hoặc hosted workflow;
  giữ các giới hạn và lệnh tiếp tục trong STATUS dưới 100 dòng.
- Chép release ra `./winmng` ngoài Git, restart cùng root tạm tại
  `http://127.0.0.1:8767`, PID 3355084; login/CSS/settings JS HTTP 200,
  SHA process khớp release và hash config giữ nguyên. Không đổi dữ liệu thật.

## Installer: giữ trạng thái MSI qua nâng quyền — 2026-12-13

- Worker chỉ xử lý dòng `- ` đầu UTODO; giữ nguyên toàn bộ UTODO. Ba agent
  kiểm tra độc lập Linux, MSI và workflow; không đổi client/dữ liệu thật.
- `installer/windows/Product.wxs`: đặt `Secure=yes` cho năm property tìm
  registry. AppSearch không chạy lại ở execute sau UI; thiếu Secure có thể
  làm mất root/lựa chọn cũ và thông tin kiến trúc khi chuyển sang server
  nâng quyền, gây từ chối repair hợp lệ. Giữ nguyên chính sách repair/upgrade.
- `tests/windows_installer.test.cjs`: đọc XML thật, xác minh đầy đủ property
  tìm kiếm public/secure. `installer/windows_ui_smoke.ps1` kiểm tra root và
  lựa chọn 0/1 đã tìm xuất hiện ở Property(S) sau UI, trước khi cố ý abort.
  Các commit: d46c367, 0e6d8e7, e482972, 0e5bd7d.
- Kiểm chứng: fmt, Clippy `-D warnings`, **137 test Rust** tuần tự, **179
  test Node** không skip, release GNU/x64 musl, standalone cả hai, HTTPS,
  relay, actionlint và diff check đạt. Rust song song ban đầu có một timeout
  PTY; chạy riêng và toàn bộ tuần tự đạt. Windows GNU chỉ type-check với
  hai cảnh báo import cfg có sẵn. Browser vẫn timeout CDP Page.navigate.
- Linux x64 installer thật qua check/cài path Unicode và ký tự đặc biệt,
  so byte/mode, giữ config tạm và standalone HTTP/API. WiX 5.0.2 dưới Wine
  compile/link/default ICE x64/ARM64 bằng PE fixture vô hại; COM query xác
  minh đủ chín SecureCustomProperties. Parser PowerShell/XML và C# UI đạt.
- Chưa có native Windows x64/ARM64, Linux ARM64 phần cứng thật hoặc kết quả
  hosted workflow; STATUS giữ NOT READY và ghi lệnh tiếp tục kiểm chứng.
  Không gọi Wine/type-check là runtime Windows. Release mới chạy tại
  `http://127.0.0.1:8767`, PID 3208063, cùng root tạm; login/CSS/settings JS
  HTTP 200, SHA process trùng release/`./winmng`, hash config giữ nguyên.

## Review tiếp installer: repair MSI và đường dẫn UI — 2026-12-13

- Chỉ review dòng `- ` đầu UTODO, đối chiếu diff mới nhất và phối hợp ba
  agent theo Linux, UI MSI và thành phần Windows. Giữ nguyên tác vụ vì
  chưa có bằng chứng MSI native Windows x64/ARM64 và workflow hosted.
- `installer/windows/Product.wxs`: chặn đổi PATH/service khi repair trước
  costing để registry không lệch các component đã cài; repair luôn khôi
  phục thư mục binary/data đã cài. Cài mới/major upgrade vẫn ưu tiên CLI.
  README và regression XML đồng bộ; không dùng Transitive cho hai component
  dùng chung executable. `windows_smoke.ps1` kiểm tra từ chối từng lựa chọn
  và thử đổi hai root trong cả bốn tổ hợp; xác minh service/PATH/registry/
  dữ liệu giữ nguyên. Nếu gỡ cleanup lỗi, giữ fixture/log để phục hồi.
- `installer/windows_ui_smoke.ps1`: thêm PathEdit và Browse/OK với đường
  dẫn Unicode/chứa `&`, readback và chuyển focus qua Windows API. Kiểm tra
  INSTALLFOLDER/DATADIR cuối trong log và không tạo thư mục trước abort.
- Kiểm chứng cục bộ: fmt, Clippy `-D warnings`, **137 test Rust**, **178
  test Node** không skip, release GNU/x64 musl, standalone cả hai binary,
  HTTPS/WSS, relay, actionlint và diff check đạt. GNU Windows chỉ type-check
  với hai cảnh báo import cfg có sẵn, không phải runtime Windows.
- Linux x64 chạy trực tiếp; ARM64 qua QEMU/binfmt và BusyBox ARM64: đóng
  gói thật, `--check`, cài vào path có dấu/nháy/ký tự đặc biệt, so byte/mode,
  giữ config tạm và standalone HTTP/API đạt. Chưa chạy ARM64 phần cứng thật.
- WiX 5.0.2 dưới Wine compile/link/default ICE cả x64/ARM64 bằng PE fixture
  vô hại; query MSI xác minh restore/default 51–57, guard 58 trước costing
  800 ở cả hai sequence. Parser PowerShell/C# UI đạt; các smoke native mới
  vẫn cần chạy trên Windows thật. Browser thử lại vẫn timeout CDP
  `Page.navigate`, không khẳng định browser pass.
- Release musl chạy tại `http://127.0.0.1:8767`, PID 2925904, cùng root tạm;
  login/CSS/settings JS HTTP 200, hash process trùng release/`./winmng`,
  hash config giữ nguyên. STATUS gộp dưới 100 dòng, ghi rõ phần còn thiếu;
  không đổi dữ liệu thật, client hoặc các tác vụ khác.

## Review độc lập installer, sửa trạng thái checkbox MSI — 2026-12-13

- Chỉ review tác vụ installer ở dòng `- ` đầu UTODO; giữ nguyên dòng này
  vì chưa đủ kiểm chứng Windows native/ARM64 và upgrade/UI thực tế. Hai
  agent đối chiếu độc lập Linux và Windows, không làm tác vụ tiếp theo.
- `installer/windows/UI.wxs`: sửa checkbox PATH/service khi giá trị đã lưu
  hoặc CLI là `0`. Windows Installer coi chuỗi không rỗng là checked; nay
  checkbox dùng property UI riêng chỉ có khi bằng `1`, nút Install chuyển
  lại đúng `0`/`1` trước khi chạy. `tests/windows_installer.test.cjs` đọc
  XML thật và kiểm tra 16 tổ hợp giá trị ban đầu/thao tác đổi hai lựa chọn.
- Reviewer tự chạy fmt, Clippy `-D warnings`, **137 test Rust**, **177 test
  Node**, build release GNU và x64 musl, standalone, HTTPS/WSS, relay và
  actionlint đều đạt. GNU Windows check `--tests` đạt với hai cảnh báo import
  cfg có sẵn; đây chỉ là type-check. Linux installer thật được đóng gói,
  `--check`, cài prefix tạm có dấu cách, so byte và standalone HTTP/API đạt.
- XML MSI mới compile/link/bind/ICE validation bằng WiX 5.0.2 dưới Wine
  cho x64/ARM64 với PE fixture vô hại; không phải cài MSI/chạy Windows thật.
  Còn thiếu native install/repair/service/uninstall/PATH/data, UI và major
  upgrade; cần kiểm tra ACL khi đổi DATADIR vì component dữ liệu permanent.
  Workflow installer chưa có trên origin (API trả 404), chưa chạy hosted CI.
- Browser smoke thử với Google Chrome đã cài nhưng timeout CDP Page.navigate
  trước kiểm tra UI; không khẳng định browser pass. Khởi động lại release
  musl ở `http://127.0.0.1:8767`, PID 2509915, cùng root dữ liệu tạm; login,
  CSS, settings JS 200, process SHA trùng release/`./winmng`, config giữ nguyên.
  Không thay đổi dữ liệu thật; STATUS giữ dưới 100 dòng và ghi rõ phần còn thiếu.

## Installer Linux/Windows và Windows SCM — 2026-12-13

- Worker chỉ xử lý dòng `- ` đầu tiên của UTODO: installer `.sh` tự giải
  nén từng kiến trúc Linux, MSI Windows và workflow Actions riêng. Không
  sửa/xóa/sắp lại UTODO, không làm các tác vụ encode/view-only/store kế tiếp.
- `installer/linux/`: nhúng nguyên binary gzip, chỉ nhận ELF64 tĩnh đúng
  x64/ARM64; từ chối interpreter/shared library khi đóng gói. Installer
  kiểm tra OS/CPU, SHA-256 và chạy `--help` trong home/root tạm trước khi
  ghi đích; có màu, `--check`, `--yes`, `--prefix`, thay binary nguyên tử.
  Không tải thêm, không tạo module hoặc đổi dữ liệu `~/.winmng`.
- `installer/windows/`: WiX 5.0.2, MSI per-machine có UI gọn chọn thư mục,
  PATH và service bật sẵn. Native MSI tables quản lý PATH/service, repair,
  uninstall và upgrade; lưu lại hai thư mục/hai lựa chọn, CLI được ưu tiên.
  Dữ liệu service `%ProgramData%\WinMNG` chỉ SYSTEM/Administrators, giữ
  nguyên khi gỡ/cập nhật; console vẫn mặc định `%USERPROFILE%\.winmng`.
  Script ZIP cũ chuyển sang entry point MSI, công cụ manual service nhận
  cờ SCM mới; không đóng gói source/example/dữ liệu riêng.
- `src/windows_service.rs`, `src/main.rs`: SCM native qua Windows API,
  `--windows-service --root ABSOLUTE_PATH`, service WinMNG LocalSystem;
  báo Running sau bind, STOP/SHUTDOWN đi qua cleanup terminal/agent/module
  hiện có; tránh handoff LocalSystem lặp lại, không thêm dependency.
- `.github/workflows/installers.yml`: workflow manual **Build installers**,
  bốn target musl/MSVC và CRT tĩnh/cache theo target; artifact chỉ `.sh`
  hoặc `.msi`. Có install/standalone smoke Linux và install/repair/SCM
  restart/uninstall/options smoke Windows với root tạm. Không sửa build.yml.
- Kiểm chứng cục bộ: fmt, Clippy `-D warnings`, **137 test Rust**, **176
  test Node**, release GNU và x64 musl đều đạt; standalone, HTTPS/WSS,
  relay smoke đạt. Linux installer cuối cài vào prefix tạm, byte binary
  trùng release musl và standalone smoke đạt. Actionlint, PowerShell/XML
  parser và kiểm tra đầu vào PE/version/output đều đạt.
- WiX thật compile/link/bind/ICE validation cả x64/ARM64 dưới Wine bằng
  PE fixture vô hại; dùng CAB mszip. Đây không phải test cài MSI hoặc
  runtime WinMNG trên Windows. Windows GNU type-check --tests đạt; ARM64
  MSVC local dừng ở ring vì thiếu header Windows SDK. CI/native Windows,
  ARM64 và Termux chưa chạy; không khẳng định kết quả các môi trường đó.
- Release mới chép ra `./winmng` ngoài Git, restart cùng root tạm tại
  `http://127.0.0.1:8767`, PID 2228134; login/CSS/Settings JS HTTP 200,
  SHA process trùng release, config tạm giữ nguyên. Installer Linux thật
  ở `artifacts/winmng-2.0.0-linux-x64.sh` ngoài Git (~4,53 MB).

## Review độc lập README — 2026-12-13

- Hoàn tất duy nhất tác vụ đầu UTODO: “tạo lại README.md gọn vừa”. Hai agent
  đối chiếu độc lập hướng dẫn với source, script build và workflow. README
  còn 222 dòng; bổ sung FFmpeg `x11grab`/`kmsgrab` cho capture Linux và
  Node.js 22+ cho lệnh kiểm tra JavaScript/trình duyệt.
- Reviewer tự chạy: fmt, Clippy `-D warnings`, 135 test Rust, 159 test Node,
  build release Linux x64 GNU; standalone, HTTPS/WSS và relay smoke đều đạt.
- Browser smoke timeout ở `Page.navigate` trước login. Probe độc lập cũng
  treo với HTTP server localhost tối giản nhưng mở được trang `data:`; chưa
  xác minh browser smoke trong môi trường Chromium này. Không sửa ứng dụng
  để né lỗi môi trường; không khẳng định runtime Windows/ARM64/Termux.
- Chép release ra `./winmng` ngoài Git, restart cùng root tạm tại
  `http://127.0.0.1:8767`; login/CSS/Settings JS trả HTTP 200, process khớp
  release và hash dữ liệu tạm giữ nguyên (trừ log). Không đổi dữ liệu thật.
- Gỡ đúng dòng README đã hoàn tất khỏi UTODO; giữ nguyên các tác vụ còn lại.

## Rút gọn README vận hành — 2026-12-13

- Chỉ xử lý tác vụ đầu tiên trong `UTODO.md`: viết lại `README.md` từ 492
  dòng còn 219 dòng, giữ hướng dẫn chạy nhanh, root dữ liệu, cấu hình,
  HTTPS/relay, tính năng, build và kiểm tra; bỏ nội dung lặp và chi tiết API.
- Đối chiếu mã nguồn và review độc lập: ghi đúng ưu tiên token/CLI, reset ID
  ngẫu nhiên, vị trí cấu hình Remote và vòng đời log. Không sửa backend/client
  hoặc thay đổi các dòng công việc trong `UTODO.md`.
- Kiểm chứng Linux x64 GNU: fmt, Clippy `-D warnings`, 135 test Rust, 159
  test Node và build release đạt. Standalone, HTTPS/WSS và relay smoke đạt
  bằng release, dùng dữ liệu tạm. Không chạy browser hoặc runtime target khác.
- Chép release ra `./winmng` ngoài Git và restart cùng root tạm tại
  `http://127.0.0.1:8767`; login/CSS/Settings JS trả 200, hash process khớp
  release và toàn bộ file dữ liệu tạm đã có được giữ nguyên (trừ log).

## Bỏ smoke test khỏi build Linux/Windows — 2026-12-12

- `.github/workflows/build.yml`: bỏ toàn bộ smoke/runtime test, chạy
  `--help` và Rust unit test Windows khỏi hai job build. Bỏ Node setup và
  các gói Linux chỉ dùng cho smoke; giữ job `checks` riêng như trước.
- Giữ bốn target Linux musl/Windows MSVC, CRT tĩnh, cache theo target,
  kiểm tra ELF/CRT và upload artifact chỉ chứa binary. Job Windows Rust-only
  tiếp tục kiểm tra khả năng build khi không có compiler cài sẵn.
- Kiểm chứng: `actionlint`, parse YAML, đối chiếu cấu trúc workflow và
  `git diff --check` đạt. Không sửa backend/client; không chạy lại runtime
  hoặc khẳng định kết quả CI đa target trong lượt thay đổi workflow này.

## Hoàn thiện build và vòng đời tiến trình Windows — 2026-12-12

- `build-windows.ps1`: dùng SHA-256 và giải nén ZIP của .NET để Windows
  PowerShell được gọi từ PowerShell 7 vẫn chuẩn bị compiler được. Đưa
  compiler portable đã xác minh vào PATH của riêng tiến trình build để Rust
  tìm `dlltool.exe`; kiểm tra cả công cụ này khi dùng cache. Không đổi PATH
  hệ thống, phiên bản hoặc checksum compiler đã ghim.
- `src/windows_agent.rs`, `src/common/`: tạo LocalSystem replacement ở trạng
  thái suspended, gắn Windows Job rồi resume; đóng launcher dọn server và
  tiến trình con. Lỗi gắn Job dọn child rồi fallback có log. CMD ngắn đã thoát
  trước khi gắn Job vẫn được thu output/status; COMSPEC rỗng dùng `cmd.exe`.
- `src/features/modules/backend.rs`: giữ Job riêng cho mỗi action/module,
  dọn cây tiến trình khi stop/drop hoặc parent đã thoát; bỏ taskkill theo PID.
  Kiểm tra giới hạn và trạng thái shutdown trước khi spawn background.
- `src/features/files/backend.rs`: chặn tên thiết bị DOS, alias có dấu
  chấm/khoảng trắng cuối và ADS trong tên mới hoặc entry archive Windows;
  giữ tên UTF-8, dấu nháy và đường dẫn Unix. Remote Windows thêm EXTENDEDKEY
  cho phím điều hướng và nhả touch tại tọa độ lần inject cuối.
- `tests/windows_smoke.cjs`, workflow: thêm kiểm tra Windows thật cho binary
  độc lập ở đường dẫn tiếng Việt, file CRUD/download/range, CMD/ConPTY,
  Unicode, resize, ownership, dọn descendant và đóng launcher. Hai target
  MSVC chạy Rust unit test; GNU kiểm tra build chỉ có Rust và compiler tải
  tự động. Giữ bốn artifact musl/MSVC chỉ chứa binary và CRT tĩnh.
- Fixture Rust trả ConPTY cursor-position query, kiểm tra CMD ghi file UTF-8
  thật và chấp nhận CRLF của checkout Windows. Relay nhận request streaming
  đến trước hello_ack vẫn trả header lặp đầy đủ, giữ các Set-Cookie.
- Kiểm chứng cục bộ: fmt, Clippy `-D warnings`, **135 test Rust** và **159
  test Node** đạt. File errors, terminal ownership và ZIP module smoke đạt;
  release cuối qua standalone, HTTPS/WSS và outbound relay smoke.
- Release Linux x64 GNU **10.605.392 byte** chép ra `./winmng` ngoài Git và
  restart cùng thư mục dữ liệu tạm tại `http://127.0.0.1:8767`. Login/CSS/
  Settings JS trả HTTP 200; hash process trùng release và dữ liệu tạm đã có
  giữ nguyên. Mọi smoke dùng dữ liệu tạm; không thay đổi dữ liệu thật.
- Kết quả runtime Windows và CI đa target cuối được bổ sung sau khi workflow
  hoàn tất; không coi kiểm tra kiểu module Windows trên Linux là runtime.

## Ổ Linux, dialog lỗi file và Windows tự chuẩn bị build — 2026-12-12

- `src/features/files/backend.rs`: chỉ hiện mount là thư mục có quyền đọc
  và truy cập; bỏ bind mount dạng file của Docker. Danh sách file trả
  `is_file` và nhận diện đúng target của symlink, giữ đường dẫn Unix.
  `src/common/fs.rs` kiểm tra regular file trước/sau open, dùng O_NONBLOCK
  trên Unix để đổi path thành FIFO không làm treo worker; editor và download
  cùng dùng helper này, giữ hỗ trợ byte range và tải theo luồng.
- `file_manager.html`: file đặc biệt, lỗi thư mục/editor/upload/tải file và
  thao tác quản lý đều hiện trong dialog. Nút tải không điều hướng trang;
  HEAD xác minh rồi giao attachment cho trình duyệt qua iframe sandbox,
  tối đa 8 iframe có hạn sống. Lỗi GET sau HEAD vẫn hiện dialog. Không tải
  toàn bộ file vào Blob; hủy request/dọn frame khi rời trang.
- `build.bat`, `build-windows.ps1`: chỉ cần cài Rust/rustup thủ công, script
  tự lấy Rust GNU và compiler LLVM-MinGW portable ghim phiên bản/SHA-256,
  cache ngoài repository; không cài Visual Studio/MSVC/SDK hay đổi PATH hệ
  thống. Giữ lựa chọn MSVC có sẵn. `build.yml` thêm job Windows với PATH
  chỉ có Rust/công cụ Windows, build rồi kiểm tra runtime; bốn target
  artifact musl/MSVC và static CRT hiện có vẫn được giữ.
- `windows_agent.rs`: khi chuyển LocalSystem, giữ stdout/stderr/stdin
  được redirect bằng cách duplicate handle từ parent trước runtime, để
  log/readiness vẫn tới chương trình gọi. Không đổi thư mục dữ liệu.
- Thêm regression Rust cho mount/special file/symlink, test client dialog
  và native smoke với FIFO/socket/device/missing file. Fmt, Clippy
  `-D warnings`, **132 test Rust** và **159 test Node** đạt. Script
  PowerShell qua parse và kiểm tra luồng giả lập; runtime Windows sẽ do CI
  xác nhận. Browser smoke vẫn bị môi trường Chromium treo khi mở HTTP
  localhost, kể cả trang thử độc lập; không báo lượt browser này đạt.
- Release Linux x64 GNU **10.604.480 byte** đã build/chạy; native file
  smoke xác minh Docker file mount bị ẩn, 21 trường hợp special/missing/
  directory trả lỗi nhanh, symlink thường và byte range vẫn dùng được.
  Standalone smoke đạt. Chép bản mới ra `./winmng` ngoài Git và restart
  cùng thư mục dữ liệu tạm tại `http://127.0.0.1:8767`; HTTP login/CSS/JS
  200, hash process trùng release và dữ liệu tạm đã có không đổi.

## Chống xung đột từng terminal, Remote vẫn dùng đồng thời — 2026-12-12

- Làm rõ trong README: quyền input/resize/delete chỉ thuộc từng phiên
  terminal; nhiều người vẫn mở các terminal riêng và làm việc cùng lúc.
  Remote desktop giữ hai kết nối xem/điều khiển đồng thời khi Allow input
  được bật, không thêm cơ chế lấy quyền độc quyền cho Remote.
- `src/features/shell/shell.html`: đưa tab đang chọn vào khóa cache layout;
  chuyển giữa hai terminal trong cùng viewport vẫn căn kích thước của
  terminal được chọn. Viewer tiếp tục giữ grid của người điều khiển;
  pinch zoom không tự resize PTY.
- `tests/shell_viewport.test.cjs`, `tests/shell_ownership_smoke.cjs`: kiểm
  tra chuyển tab, hai terminal cùng chạy lệnh và giữ grid riêng; takeover,
  disconnect/delete của một terminal không ảnh hưởng terminal kia. Khóa
  điều khiển của phiên này không thể xóa phiên khác.
- `tests/native_remote_smoke.cjs`: hai phiên đăng nhập riêng đồng thời
  nhận ảnh desktop X11 và gửi phím thật; đóng một phiên giải phóng nút
  chuột của phiên đó, phiên còn lại vẫn nhận hình và điều khiển. Kiểm tra
  trực tiếp và qua outbound relay đều đạt bằng release cục bộ; lượt
  trực tiếp cuối chạy với binary có bản sửa layout terminal mới nhất.
- Kiểm chứng: fmt, Clippy `-D warnings`, **128 test Rust**, **153 test
  Node** đạt. Release Linux x64 GNU build thành công; terminal ownership,
  native X11 và standalone smoke đạt với bản cuối, dùng dữ liệu tạm.
- Chromium smoke chưa đạt: timeout ngay `Page.navigate` trước login.
  Một trang HTTP localhost tối giản độc lập WinMNG cũng treo trước khi
  gửi request, kể cả khi tắt extension/network nền/proxy; ghi nhận giới
  hạn môi trường browser hiện tại, không coi đó là lượt UI test thành công.
- Chép release **10.594.416 byte** ra `./winmng` ngoài Git và khởi động lại
  `http://127.0.0.1:8767` bằng cùng thư mục dữ liệu tạm. HTTP login/CSS/JS
  trả 200; hash binary đang chạy trùng release, file cấu hình/dữ liệu tạm
  đã có được giữ nguyên. Chưa kiểm chứng runtime Windows/Android thật
  hoặc CI đa target trong lượt này.

## Script build nhanh cho Linux/Termux và Windows — 2026-12-12

- Thêm `build.sh` và `build.bat`: build release với `--locked`, mặc định
  dùng target của `rustc`, nhận một target tuỳ chọn và chép binary ra gốc
  project. Gọi được từ thư mục khác; hỗ trợ `CARGO_TARGET_DIR`, giữ cache
  Cargo cho lần sau, không tự chạy server hoặc thay đổi dữ liệu người dùng.
- Bash thay binary qua file tạm rồi đổi tên để build lại được khi server
  Unix đang chạy. Batch yêu cầu Windows MSVC, bật CRT tĩnh và báo lỗi nếu
  build/copy thất bại; giữ đường dẫn có khoảng trắng và dấu `!`. README
  bổ sung lệnh nhanh, điều kiện toolchain và phân biệt native với Linux musl.
- Kiểm chứng cục bộ: Bash syntax/help/tham số sai đạt; gọi script thực từ
  `/tmp` với `CARGO_TARGET_DIR` build release Linux x64 GNU thành công.
  Standalone smoke đạt với binary mới; build lại dùng cache mất 0,24 giây
  trong Cargo, thay binary khi server đang chạy và HTTP tiếp tục trả 200.
- Bản mới đang chạy tại `http://127.0.0.1:8767` với home/`--root` tạm;
  login/CSS trả 200 và hash process trùng `./winmng`. Không đổi dữ liệu thật.
  Batch đã review, chưa chạy trên Windows; chưa chạy CI đa target hoặc
  kiểm chứng runtime Termux/ARM64 trong lượt này.

## Quyền Windows, terminal nhiều máy và Remote Desktop codec — 2026-12-12

- `src/windows_agent.rs`, `src/main.rs`: Windows manager đang elevated
  Administrator tự tìm token LocalSystem và thử handoff bằng tiến trình con
  có giám sát; tài khoản thường giữ identity hiện tại. Giữ CLI, biến môi
  trường, working directory và thư mục dữ liệu canonical ban đầu. Listener
  báo readiness sau bind; timeout/lỗi quyền dọn tiến trình con thuộc lượt
  này rồi fallback về Administrator. Không cài service/scheduled task và
  không đổi nhánh Linux. Có test ghép tham số Windows.
- `src/features/shell/`: cỡ chữ 8–32 px chỉnh trực tiếp trên Console và
  lưu trong tùy chọn trình duyệt. Nhiều client chia sẻ cùng đầu ra PTY, nhưng
  một client giữ quyền input/resize/delete; client khác xem read-only và có
  thể Take/Release control. Ngắt kết nối giải phóng quyền; số viewer giới
  hạn và API terminal polling cũ không thể chèn vào terminal mới. Handshake
  quyền điều khiển đến trước output để viewer không có khoảng ghi khi nối.
- `src/features/monitor/`: Remote có JPEG, Raw RGBA, H.264, H.265/HEVC và
  AV1; capabilities dò encoder FFmpeg có sẵn ở máy host, trình duyệt dò
  WebCodecs trước khi bật codec. Có chọn ưu tiên giải mã phần cứng/phần mềm.
  Codec video dùng frame đầy đủ, bounded pipe/output queue và ACK sau decode;
  kích thước lẻ hoặc lỗi decoder quay về JPEG. Raw giữ damage rectangle.
  Không thêm dependency Rust; FFmpeg chỉ cần cho codec video.
- Chuột PC: sửa press ngay tại điểm bắt đầu kéo, hỗ trợ trái/phải/giữa và
  chords, giữ pointer capture ngoài canvas, nhả nút khi mất focus và giữ tọa
  độ đúng sau zoom. Thêm browser smoke dùng API giả lập nên không inject input
  vào desktop host.
- Kiểm chứng cục bộ: fmt, Clippy `-D warnings`, **128 test Rust** và **151
  test Node** đạt; FFmpeg encode thực tế H.264/H.265/AV1 đạt trên host Linux.
  Release smoke standalone, Chromium desktop/mobile/Remote, terminal multi-
  client ownership và backpressure đạt bằng binary mới; PC mouse Chromium
  kiểm tra click/drag/chords/wheel/zoom. Full MSVC build và runtime Windows,
  Android IME thực tế, cùng codec WebCodecs trên trình duyệt mục tiêu chưa
  xác minh trong lượt này.
- Bản release sau cùng và URL kiểm tra tạm sẽ được ghi sau khi hoàn tất
  restart HTTP smoke; không sửa dữ liệu thật.

## Sửa Remote sidebar, Telex PTY và pinch zoom terminal — 2026-12-11

- `src/features/monitor/monitor.html`: tăng nút điều khiển thanh bên từ 32 lên
  41,6 px (30%), giữ nguyên hai hàng phím shortcut. Chặn compatibility click
  bị retarget vào nút vừa lộ ra sau khi mở tay nắm; chạm mới vẫn thao tác được.
- `src/features/shell/shell.html`: pinch zoom native không còn làm terminal tự
  đổi grid hoặc giữ scale mới; thanh phím và ô IME vẫn bám visual viewport,
  còn bàn phím và xoay màn hình tiếp tục cập nhật vùng terminal.
- `src/features/shell/backend.rs`: bật IUTF8 trên PTY Linux/Android để thao
  tác thay thế Telex `ba → bá → bas → bash` và xoá emoji không để byte UTF-8
  lỗi trong canonical input. Thêm regression đọc PTY thật.
- Kiểm thử nguồn Chromium Remote và toàn bộ 150 test client đạt; test PTY
  native đạt. Release Linux x64 musl 10.505.920 byte đã build, standalone
  smoke và Chromium mobile/Remote smoke đều đạt. Binary mới đang chạy tại
  `http://127.0.0.1:8767` bằng thư mục dữ liệu tạm; HTTP login trả 200.

## Yêu cầu xuyên suốt

- Viết lại backend hoàn toàn bằng Rust, ưu tiên tốc độ và mức dùng RAM thấp.
- Xoá toàn bộ file Python cũ và build/cache không còn dùng.
- Giữ nguyên client HTML/CSS và dữ liệu; chỉ sửa client để fix lỗi hoặc tương thích, không xoá file client.
- Tự xử lý và kiểm tra nhiều lượt các lỗi đường dẫn Linux, terminal tiếng Việt trên mobile và lỗi phát hiện thêm. Chủ dự án yêu cầu phối hợp 6 agent.
- Giữ `pass.hash`, ID client, trạng thái relay, cấu hình module và dữ liệu người dùng.

## Giảm lag thao tác, cập nhật ZIP và tab quản lý — 2026-12-10

- Phối hợp sáu agent theo vùng file và rà soát chéo. Giữ các thay đổi remote
  chưa commit đã có trước đợt này, giao diện nguồn và dữ liệu người dùng.
- `file_manager.html`: phân trang 200 hàng, giữ lựa chọn giữa các trang;
  hủy request cũ khi điều hướng/tìm kiếm/mở editor, chặn lưu lặp hoặc lưu
  nội dung chưa tải. Poll truyền file tuần tự, upload tối đa ba luồng với
  timeout và hàng đợi giới hạn; dọn request/timer khi rời trang.
- `src/modules.rs`: thêm `POST /api/modules/update` multipart `id`/`file`,
  ZIP tối đa 128 MiB, giải nén tối đa 1 GiB/10.000 entry. Chỉ một phiên cài
  hoặc cập nhật; khóa riêng từng module trả 409 khi bận, không để module
  khác chờ tác vụ dài. Giữ permit/khóa qua tác vụ filesystem khi HTTP ngắt.
- Cập nhật ZIP tạo cây tạm, hợp nhất rồi đổi thư mục có rollback: giữ nguyên
  byte `module_config.json`, file đã có trong `data/` và file ngoài gói;
  giữ quyền thư mục. Module đang chạy, ID khác, traversal, tên ZIP xung đột
  hoặc symlink/file đặc biệt được từ chối an toàn. Manifest HTML/actions
  không cần `entry`; entry được khai báo vẫn phải tồn tại. Log action được
  giữ cho tab Output, có giới hạn bộ đệm và số module.
- `app_modules.html`, `app_module_detail.html`: tìm kiếm/lọc module; tab
  Installed/Install package và Overview/Files/Output/Update ZIP, upload có
  tiến độ, chặn bấm lặp, lỗi hiển thị tại chỗ. Files chia 100 mục mỗi trang,
  Output chỉ poll khi đang xem; chuyển tab giữ iframe/config của manifest.
- `base.html`, `static/navigation.js`, CSS: tab chuyển mục nhanh, đánh dấu
  mục hiện tại, menu hỗ trợ Escape/focus. `shell.html`: tạo/đóng tab có giới
  hạn chờ và trạng thái bận, chặn callback WebSocket cũ, dọn reconnect khi
  rời trang; giữ IME và viewport mobile hiện có.
- `static/vendor/`, `src/assets.rs`: nhúng phiên bản hiện tại của FontAwesome,
  Chart.js, xterm/fit, Ace cùng font/license; không cần CDN. Editor dùng mode
  thông dụng đã nhúng, mode khác về text, tắt worker ngoài. `src/main.rs`
  trả ETag theo nội dung/304 để dùng lại thư viện khi chuyển trang và nhận
  tài nguyên mới khi đổi binary. Không thêm crate Rust hay module mẫu.
- Kiểm chứng cục bộ: fmt, Clippy `-D warnings`, **86 test Rust**, **92 test
  Node** đạt; build Linux x64 musl release. Standalone/API smoke xác minh
  ZIP import/update, giữ cấu hình/data, rollback/từ chối gói lỗi, phản hồi
  busy nhanh, module độc lập, dọn file tạm, log action và cache 304.
- Chrome thật đã kiểm tra 1.000 file, editor, PTY, tab/module ZIP qua UI với
  HTTPS/CDN bị chặn và không có request ngoài; smoke hiện có tiếp tục qua
  process nhiều core, Unicode/IME, viewport bàn phím/xoay, phím phụ và TUI.
  Smoke remote được sửa race trong fixture: chờ discovery rỗng xong mới ẩn
  overlay, rồi xác minh kéo chuột chạm đúng interaction layer; không thay
  logic remote cho lỗi fixture này.
- Chỉ xác minh runtime Linux x64/Chrome giả lập mobile. Chưa chạy Windows,
  ARM64, thiết bị Android thật hoặc CI cho đợt này. Cập nhật có symlink/file
  đặc biệt sẽ báo lỗi để giữ dữ liệu; không tự xóa các file cũ ngoài gói.

## Terminal tự co giãn, Settings và Task Manager — 2026-12-09

- Yêu cầu mới nhất cho phép cài Rust, build và chạy cục bộ; thay thế hạn chế
  không compile/test của đợt trước. Đã cài Rust stable với rustfmt/Clippy,
  target Linux x64 musl và công cụ build cần thiết. Phối hợp các agent theo
  vùng file riêng, rà soát tích hợp và kiểm tra trình duyệt thật.
- `shell.html`: dùng cùng hình chữ nhật `visualViewport` cho navbar, terminal
  và thanh phím; FitAddon cập nhật hàng/cột PTY khi mở bàn phím, xoay hoặc zoom.
  Textarea IME nằm trong vùng đang thấy để tránh Android tự pan tài liệu.
  Toàn bộ thanh phím, gồm khoảng trống, chặn thao tác đổi focus; chỉ nút
  Keyboard mở/ẩn bàn phím. Giữ composition, tiếng Việt, emoji và paste.
- Phím điều hướng mobile/hardware tôn trọng application cursor mode và
  modifier; cảm ứng trong TUI gửi đúng giao thức chuột do ứng dụng yêu cầu
  (SGR, UTF-8, urxvt hoặc byte legacy). Vuốt trong alternate screen không bật
  chuột gửi Up/Down; ứng dụng bình thường vẫn cuộn/nhập như trước. Giữ màn
  hình dùng marker để giữ dòng đang xem qua output bất đồng bộ và cắt lịch
  sử; PTY vẫn tiếp tục chạy. Tên tab dùng DOM text, không nội suy HTML.
- Thêm Settings chính (`settings.html`, `static/settings.js`, `base.html`,
  CSS, `src/assets.rs`, route trong `src/main.rs`): ngôn ngữ English/Tiếng Việt,
  sáng/tối, cỡ chữ terminal 8–32 px, lịch sử 0–10.000 dòng và chuột cảm ứng.
  Tùy chọn lưu trong trình duyệt, áp dụng ngay và đồng bộ giữa tab; không
  đổi cấu hình server hoặc dữ liệu người dùng. HTML/CSS/JS mới nhúng trong
  binary. Các template hiện có dùng tiếng Anh mặc định và bản dịch tiếng Việt
  cho nhãn chính; một số thông báo kỹ thuật/đếm động vẫn là tiếng Anh.
- `index.html`: bỏ vòng cập nhật DOM 60 fps, cập nhật theo mẫu metrics và gộp
  redraw biểu đồ; tái sử dụng tối đa 128 ô core mỗi trang, truy cập được toàn
  bộ core trên máy lớn. HTTP không chồng request, có timeout; WebSocket dọn
  fallback khi hồi phục, tự nối lại khi mất dữ liệu và dọn tác vụ khi rời trang.
  `src/system.rs` tách probe/cache/sampler process khỏi CPU metrics để quét
  process chậm không chặn CPU. Route/giao thức metrics giữ tương thích.
- Kiểm tra cục bộ: `cargo fmt --all -- --check`, Clippy với `-D warnings`,
  **64 test Rust** và **46 test client Node** đạt. Standalone smoke kiểm tra
  template/CSS/Settings nhúng, xác thực, config và module bằng dữ liệu tạm.
  Chrome mobile giả lập đã kiểm tra Settings/cỡ chữ, 4.096 core, đường dẫn
  Unicode, IME tiếng Việt/emoji, viewport bàn phím/xoay, focus phím phụ và
  giao thức TUI. Đã chạy `htop` thật qua PTY, chạm/phím lên xuống, thoát rồi
  chạy tiếp lệnh shell thành công.
- Bản Linux x64 musl dùng profile release hiện có; xác minh ELF không có
  interpreter hoặc thư viện động NEEDED. Không xác nhận Windows/ARM64 hoặc
  bàn phím Android thật từ kiểm tra giả lập; chưa chạy CI cho thay đổi này.
  Smoke cuối đã qua cả Hold ở đáy log, output tiếp tục trong khi giữ viewport,
  mở lại live output và những kiểm tra trình duyệt ở trên. Binary cuối
  **7.780.632 byte** (khoảng 7,42 MiB) được chép thành `./winmng`, ngoài Git.
  Đã chạy bản này trên `127.0.0.1:8765` với dữ liệu tạm riêng trong `/tmp` và
  xác nhận đăng nhập/Settings hoạt động; không dùng hoặc đổi dữ liệu thật.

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
## Remote desktop, relay security and Windows service — 2026-12-10

- Added bounded Linux X11 capture/input/clipboard through `ffmpeg`, `xrandr`,
  `xdotool`, `xclip`; Wayland capture/input/clipboard through `grim`, `wtype`,
  `wl-copy`/`wl-paste`; and DRM/KMS GPU capture through a short-lived `ffmpeg`
  adapter. Capabilities and unavailable compositor permissions are reported
  explicitly.
- Added `remote_desktop` configuration plus authenticated GET/PUT settings and
  capability APIs. Input injection remains disabled until `allow_input` is
  enabled. CLI overrides are available for backend, input backend, FPS, quality,
  scale and input permission.
- Added first-run password setup with confirmation through the login page and
  interactive TTY startup, atomic no-overwrite scrypt storage, and preserved
  `--setpass` compatibility.
- Relay clients can maintain an outbound connection from private networks with
  reconnect backoff and an optional constant-time `WINMNG_RELAY_TOKEN` or
  `relay.token` shared secret. Tokens are not persisted in relay state or logs.
- Added Windows service identity detection and PowerShell installer scripts for
  LocalSystem, administrator fallback, or current-user scheduled-task mode,
  including ACLs, recovery, optional firewall rules and clean uninstall.
- Validation: `cargo fmt`, `cargo clippy --all-targets --locked -- -D warnings`,
  `cargo test --locked` (76/76), `node --test tests/*.test.cjs` (51/51), and
  `cargo build --release --locked` pass. Browser smoke was not run because
  Chromium is unavailable in this Linux environment. Standalone smoke exposed
  and fixed compatibility with ephemeral port 0; rerun after this update.

## Remote desktop Linux sessions and capture — 2026-12-10

- `monitor.html`: bỏ phần chọn input backend riêng; input và clipboard theo
  backend capture. Trong Settings ngay tab Remote có thể tạo X11/Wayland mới
  với startup command do người dùng nhập. Log phiên mở ngay khi nhận ID,
  cập nhật realtime mỗi 700 ms, giữ 90 dòng gần nhất và có nút copy toàn bộ.
  Chỉ chọn màn hình mới sau khi trạng thái `running`; nếu startup/capture lỗi,
  dialog giữ log lỗi và backend dừng process group của phiên.
- `src/remote.rs`, `src/remote_session.rs`: API xác thực cho setting startup
  mặc định, tạo/xem/dừng session. Phiên giới hạn bốn hoạt động và 16 log gần
  nhất; lệnh startup, compositor và capture có vòng đời process riêng. Xvfb
  dùng kích thước cấu hình ngay cả khi xrandr không liệt kê output. Khi manager
  chạy root, desktop và startup chạy dưới `SUDO_UID/GID` hoặc `nobody`.
- `src/remote_linux.rs`: capture X11 dùng ffmpeg với display/auth riêng, có
  fallback geometry cho Xvfb; Wayland dùng grim. Capture, input và clipboard
  nhận cùng environment/backend. Tiến trình trợ giúp bị giới hạn thời gian,
  nhóm process và output; parser PPM giữ nguyên byte pixel khoảng trắng.
- `src/config.rs`, `src/main.rs`, `settings.html`, `static/settings.js`:
  bỏ `input_backend`, thêm `remote_desktop.default_xstartup` (mặc định
  `xterm`, giới hạn 1–8192 byte), cập nhật Settings chung chỉ chỉnh lệnh
  startup mặc định. `README.md` mô tả dependency Xvfb/ffmpeg và sway/grim.
- Kiểm chứng cục bộ: `cargo fmt --all -- --check` đạt theo báo cáo agent;
  `cargo build --release --locked --target x86_64-unknown-linux-musl` đạt.
  Binary static PIE stripped 8.161.688 byte được chép thành `./winmnt`.
  Không chạy test hoặc smoke theo yêu cầu; runtime X11/Wayland thật chưa được
  kiểm tra trong lượt này. Build cảnh báo wrapper `new_backend` chưa được dùng
  trên Linux.

## Remote mobile: bàn rê chuột và zoom — 2026-12-10

- `monitor.html`: rê một ngón di chuyển con trỏ tương đối và giữ vị trí khi
  nhấc tay; chạm một ngón click trái, chạm hai ngón click phải. Kéo hai ngón
  lên/xuống luôn cuộn desktop ở mọi mức zoom. Chạm hai lần rồi kéo hỗ trợ
  kéo thả; hủy cảm ứng, thêm ngón, mất focus/bắt chuột và rời trang nhả
  trạng thái đang giữ. Con trỏ cục bộ tự theo vùng nhìn khi zoom.
- Chụm/tách hai ngón và Ctrl + lăn chuột điều chỉnh zoom liên tục 100–400%,
  giữ điểm nội dung dưới tâm zoom; bỏ bước nhảy 5%. Thanh bên cố định gọn
  chứa bàn phím, toàn màn hình, cài đặt, âm thanh và hướng dẫn. Nút zoom mở
  thanh trượt 1%, nút +/− và Fit; thanh bên nằm ngoài vùng desktop và cập
  nhật theo viewport khi xoay. `README.md` bổ sung cách thao tác.
- Lệnh chuột dùng giao thức mouse hiện có, kể cả trên Windows; hàng đợi
  giới hạn 32 lệnh, một request đang chạy, gộp các lệnh rê/cuộn liên tiếp.
  Thứ tự nhấn/nhả được giữ, nhả chuột về đúng desktop đã nhận nhấn kể cả
  khi đổi lựa chọn màn hình. Giữ nguyên route, dữ liệu và tài nguyên nhúng.
- `src/remote_linux.rs`, `src/remote_session.rs`: bỏ wrapper không dùng,
  sửa định dạng và hai cảnh báo Clippy có sẵn. Test backend không hỗ trợ
  trong `src/remote.rs` dùng GPU tường minh để không click desktop thật
  của máy chạy test.
- Kiểm chứng cục bộ: formatter và Clippy `-D warnings` đạt; **76 test Rust**,
  **72 test client Node** đạt, gồm regression cảm ứng và hàng đợi chuột mới.
  Build release Linux x64 musl đạt; ELF static PIE stripped, không có
  interpreter hoặc thư viện NEEDED. Binary **8.190.440 byte** được chép
  thành `./winmng` (ngoài Git). Standalone smoke và smoke Chromium tổng thể
  đạt với binary này và thư mục home/dữ liệu tạm.
- `tests/remote_browser_smoke.cjs` chạy Chromium mobile với binary nhúng,
  chặn input tại HTTP để tránh điều khiển desktop thật: thanh bên, con trỏ
  tương đối, click trái/phải, cuộn khi zoom, thanh trượt, pinch chậm,
  Ctrl + wheel, tích lũy wheel nhỏ, điểm neo zoom, Fit không tràn khi con
  trỏ ở mép, xoay màn hình và nhả khi mất bắt chuột đều đạt; không có lỗi JS.
- Chưa xác nhận Android/Windows trên thiết bị thật; không chạy CI đa target
  trong lượt này. Dữ liệu, mật khẩu và cấu hình thật không được thay đổi.

## Remote and terminal latency fixes — 2026-12-11

- `monitor.html`, `src/remote.rs`: allow eight ordered desktop inputs in flight
  so keys and pointer events do not each wait a network round trip. Saturated
  queues retain accepted releases; socket recovery serializes unsent HTTP input
  and does not replay uncertain requests. Recover a stalled JPEG decode/draw.
  Track held mouse buttons only after a successful press.
- `src/remote.rs`: keep draining native capture while the browser decodes, but
  stop encoding/prefetching until its frame acknowledgement. Resume with a
  delta against the last delivered pixels, so a slow viewer gets current screen
  state instead of a stale queued frame.
- `src/remote_linux.rs`: limit FFmpeg scaling/encoder workers and use fast
  bilinear when downscaling. Isolated 2560x1440→1792x1008 Xvfb capture retained
  25 FPS while helper threads fell 21→8 and measured CPU fell about 58%.
  Validate frame bounds before spawning and retain a complete final frame at
  EOF. Downscaled images use a slightly softer filter; native-resolution frames
  are unchanged.
- `shell.html`, `src/shell.rs`: negotiate output acknowledgements and pause PTY
  reads when rendered output reaches 64 KiB. Input stays live during output
  stalls; the prior terminal text-stream protocol remains supported.
- Local validation: formatting and Clippy `-D warnings` pass; 103 Rust and 115
  Node tests pass. Release standalone, browser, Chromium mobile, native X11,
  Remote Chromium, and terminal backpressure smokes pass. X11 smoke measured
  4.4 ms input p95 and a 26 ms fresh frame after a delayed acknowledgement.
  Remote Chromium sent 24 actions through simulated 80 ms RTT in 253 ms with
  at most eight in flight. Terminal smoke held output to about 64 KiB during a
  500 ms renderer stall, then verified exact 2 MiB output, Ctrl+C, final output
  on exit, and legacy-client compatibility. Runtime checks used temporary data;
  Android and Windows device behavior remains unverified.

## Tự chạy ngay sau khi sửa code — 2026-12-11

- `AGENTS.md`: ghi rõ sau khi sửa backend/client phải tự kiểm tra, build
  release và chạy ngay binary mới; khởi động lại server của lượt làm việc
  nếu đang dùng bản cũ, dùng cùng dữ liệu tạm và xác nhận HTTP trước khi báo URL.
- Lượt này chỉ cập nhật hướng dẫn; bản sửa lag đã build và chạy vẫn đang phục
  vụ tại `http://127.0.0.1:8765`, dùng thư mục dữ liệu tạm của lượt trước.

## Gộp điều khiển Remote và sửa bàn phím mobile — 2026-12-11

- `monitor.html`: gộp thanh bên và thanh phím thành một thanh dưới, hai hàng
  nhỏ. Hàng trên chứa Settings/Audio/Keyboard/Zoom/Fullscreen/hướng dẫn;
  hàng dưới chứa Esc/Ctrl/Alt/Del và điều hướng, cuộn ngang tới các phím bổ
  sung. Ctrl/Alt/Shift có trạng thái nhấn giữ và ghép được với phím mobile,
  kể cả IME chỉ phát input; điều hướng và phím xoá hỗ trợ nhấn giữ và dừng
  khi nhả, huỷ, mất focus hoặc rời trang. Mất focus cũng xoá modifier vật lý
  còn giữ để tránh Ctrl/Alt bị kẹt khi không nhận được keyup.
- Thanh dưới là phần tử riêng ngoài vùng desktop. Layout theo visualViewport
  để co khung Remote khi mở bàn phím, xoay, phóng to hoặc fullscreen; hai
  hàng luôn nằm trên bàn phím. Nút phím tắt không gọi focus hoặc tự mở/đóng
  IME. Nút Keyboard chỉ dùng một đường click, focus đồng bộ, theo dõi OS
  đóng bàn phím, hỗ trợ mở lại, xoay màn hình và VirtualKeyboard geometry.
- Settings trong Remote có **Show shortcut keys**, lưu riêng tại trình
  duyệt và nhả modifier khi ẩn hàng phím. `base.html`, `static/navigation.js`,
  `static/style.css`: bỏ thanh tab dưới tiêu đề, giữ drawer và trạng thái
  route. `README.md` cập nhật thao tác thanh dưới.
- Kiểm chứng cục bộ: formatter và Clippy `-D warnings` đạt; **103 test Rust**,
  **131 test Node** đạt. Thêm 16 regression cho modifier/IME/vòng đời keyboard
  và smoke Chromium từ HTML/CSS nguồn với API giả: focus, tổ hợp phím,
  giữ/nhả/huỷ, lưu tuỳ chọn, viewport bàn phím, xoay và zoom đều đạt.
- Build release Linux x64 musl hoàn tất, binary static PIE stripped
  **10.627.624 byte** được chép ra `./winmng` (ngoài Git); kiểm tra ELF
  không có interpreter hoặc thư viện NEEDED. Theo yêu cầu riêng lượt này,
  **không chạy binary**, không khởi động lại server và không chạy smoke cần
  binary. Chưa xác minh bàn phím Android trên thiết bị thật hoặc runtime
  Windows/ARM64; không thay đổi dữ liệu/cấu hình thật.

## Tách mục source, giao diện chung và trang đăng nhập/lỗi — 2026-12-11

- Tiếp tục phần đang dở của session trước, phối hợp agent rà soát riêng
  cấu trúc chức năng, backend và giao diện. Chuyển source các mục vào
  `src/features/{dashboard,files,shell,monitor,modules,settings}/`, mỗi mục
  có `mod.rs`, metadata menu, route, backend và template tương ứng.
  `build.rs` tự phát hiện thư mục khi biên dịch; bỏ một thư mục rồi build
  sẽ bỏ riêng mục đó khỏi route/API/menu/template. Bỏ Dashboard thì `/`
  chuyển tới mục còn lại đầu tiên; bỏ toàn bộ thì hiện trang thông báo.
- Giữ nội dung client của Dashboard, Files, Shell, Remote và Modules khi
  chuyển vị trí; Settings ẩn tuỳ chọn của mục không được build. Tiện ích
  filesystem/process/Windows job dùng chung nằm ở `src/common/`, không
  còn phụ thuộc chéo giữa các mục. Cấu hình và dữ liệu của mục đã bỏ vẫn
  được giữ nguyên trên đĩa; không thêm dependency hoặc module mẫu.
- `src/ui/document.html`, `base.html`, `public.html`: dùng khung chung cho
  trang quản lý và trang công khai. Login/setup/sai mật khẩu/404/lỗi HTTP
  dùng giao diện sáng/tối với bố cục lấy cảm hứng Microsoft, theme/font
  thống nhất và tiếng Việt/English. Thêm hiện/ẩn mật khẩu, báo tiến độ,
  chặn gửi form lặp và phục hồi khi quay lại. Nội dung lỗi được escape;
  route API tiếp tục trả JSON và giữ mã HTTP, HTML 405 giữ header `Allow`.
- `src/assets.rs`, registry sinh khi build: nhúng khung chung, template
  các mục và CSS/JS mới; binary vẫn chạy riêng trong thư mục không có source.
  Giữ ETag/304 và cache revalidation của tài nguyên tĩnh qua cả middleware
  xác thực và middleware trang lỗi; trang/API mặc định `no-store`.
  Drawer đánh dấu route động kể cả qua relay, quản lý focus/Escape/Tab;
  Appearance vừa viewport hẹp/ngắn và cuộn được khi thiếu chiều cao.
- Cập nhật đường dẫn trong test client, thêm fixture MiniJinja thật,
  `tests/public_ui_browser_smoke.cjs`, `tests/navigation.test.cjs` và
  `tests/source_features_smoke.cjs`. Kiểm tra bỏ thư mục chỉ chạy trên bản
  sao source/dữ liệu tạm, không xoá thư mục thật trong repository.
- Kiểm chứng cục bộ cuối: fmt và Clippy `-D warnings` đạt; **106 test Rust**,
  **135 test Node** đạt. **7 cấu hình** bỏ từng mục hoặc bỏ toàn bộ đều qua
  Clippy và tổng **21 lượt UI test** về HTTP/template/menu, đồng thời xác
  minh cfg/route/source đăng ký và asset của mục bị bỏ không còn trong registry.
- Chromium từ source kiểm tra login/setup/sai mật khẩu/404/500, escape lỗi,
  sáng/tối, ngôn ngữ, form và viewport 1365/390/320 px; Remote controls giữ
  bàn phím/modifier/viewport sau khi chuyển source. Appearance kiểm tra thêm
  ở 280×180. Với binary release cuối, standalone smoke, browser smoke,
  upgrade browser và relay browser đều đạt: đường dẫn Unicode, IME/TUI,
  tài nguyên offline, drawer, ZIP module giữ config/data và HTTP/WebSocket
  qua relay. Mọi kiểm tra dùng dữ liệu tạm.
- Build release Linux x64 musl hoàn tất; ELF static PIE stripped
  **10.689.064 byte**, không có interpreter hoặc thư viện `NEEDED`, chép
  nguyên binary ra `./winmng` ngoài Git. Đã chạy bản mới ở
  `http://127.0.0.1:8767` với `--root` tạm riêng và xác nhận HTTP login/setup,
  CSS mới, cache, API yêu cầu xác thực và HTML 405 hoạt động. Cổng 8765 đang
  có server khác nên dùng 8767 cho bản kiểm tra này.
- Chưa chạy CI đa target, runtime Windows/ARM64 hoặc bàn phím Android trên
  thiết bị thật trong lượt này. Không thay đổi mật khẩu, ID, relay, cấu hình
  hay dữ liệu thật của người dùng.

## Login nguyên bản, tên mục WinMNG và góc bo gọn — 2026-12-11

- Theo yêu cầu sửa lại giao diện, `src/ui/login.html` dùng form căn giữa
  nguyên bản, bỏ bố cục hero, icon, nút theme và hiện/ẩn mật khẩu của bản
  vừa làm. Chỉ thêm chọn English/Tiếng Việt ở góc trên. `login.css` giữ
  đúng bảng màu và hình dạng form cũ, được nhúng qua `src/assets.rs`;
  ngôn ngữ vẫn lưu bằng Settings của trình duyệt. Setup mật khẩu, thông
  báo sai mật khẩu, escape nội dung và chặn gửi form lặp được giữ.
- `src/ui/base.html`, các template trong `src/features/`: thêm block
  `section_name` để server render header/title thành `WinMNG Console`,
  `WinMNG Monitor`, `WinMNG File Manager`… Drawer và trang lỗi dùng chữ
  `WinMNG`, bỏ biểu tượng W và tên `Server Manager` ở phần giao diện chung.
  Đổi ngôn ngữ và truy cập qua relay giữ đúng tên mục; mục bị bỏ khỏi
  source không trở lại menu. `README.md` ghi lại block dùng chung mới.
- `static/style.css`, `src/ui/public.css`: giảm bo góc navbar/nút xuống
  4 px, hộp/card chung xuống 6 px; giữ hình dạng form login gốc. Tiêu đề
  dài co gọn theo viewport, các nút điều khiển vẫn giữ kích thước.
- Chromium so sánh phần form mới với HTML/CSS tại HEAD: vị trí/kích thước
  crop và byte PNG trùng nhau trên desktop; bộ chọn ngôn ngữ nằm ngoài
  crop. Source smoke qua login/setup/sai mật khẩu, English/Tiếng Việt,
  sáng/tối theo tùy chọn đã lưu, form recovery, 404/500 và viewport
  1365/390/320 px. Render MiniJinja thật xác minh header/title của tất cả
  mục đang bật, bao gồm Console/Monitor và trang chi tiết module.
- Kiểm chứng cuối: fmt, Clippy `-D warnings`, **106 test Rust** và **135
  test Node** đạt. Build release Linux x64 musl thành công; binary static
  PIE stripped **10.689.064 byte** chép ra `./winmng`, không có interpreter
  hoặc thư viện `NEEDED`. Standalone smoke, Chromium mobile và relay browser
  đều đạt với chính binary mới. Lượt kiểm tra browser bổ sung xác minh
  language trên login thật, header/title Console/Monitor, bỏ icon thương
  hiệu, bo góc navbar 4 px và navbar vừa màn hình mobile.
- Đã khởi động lại bản kiểm tra ở `http://127.0.0.1:8767` với cùng thư mục
  dữ liệu tạm của lượt trước; xác nhận login cũ có chọn ngôn ngữ, CSS nhúng,
  cache 304 và API xác thực. Hash binary đang chạy trùng với `./winmng`.
  Không dùng dữ liệu thật; chưa kiểm chứng thiết bị Android hoặc Windows
  thật trong lượt này.

## Remote ba hàng, terminal mặc định và dialog đồng bộ — 2026-12-11

- `src/features/monitor/monitor.html`: thanh Remote có ba hàng, hàng trên
  là điều khiển và hai hàng dưới là phím; Up nằm ngay trên Down kể cả khi
  cuộn ngang. Nút cao 37,5 px (+25%), nút điều khiển rộng 45 px; giữ khoảng
  cách 12 px với hai cạnh visual viewport khi mở bàn phím, xoay hoặc zoom.
  Settings, log, hướng dẫn và zoom dùng màu/góc bo của giao diện chung;
  giữ focus trong dialog, Escape không phá IME đang ghép tiếng Việt.
- `src/features/monitor/{backend,remote_session}.rs`: xoá toàn bộ đường
  tạo desktop X11 (cấp display, Xauthority, spawn Xvfb, chờ socket). API
  từ chối tạo X11 bằng HTTP 400 và không quảng bá tính năng này; vẫn capture
  và điều khiển display X11 có sẵn. Giữ tạo Wayland; mặc định startup mới
  là `foot`, không ghi đè cấu hình startup đã lưu. Sửa `static/settings.js`
  để lựa chọn capture backend được giữ qua tải/lưu API và mở lại trang.
- `src/features/shell/`: tab mới là Shell/CMD thường, bỏ nhãn/icon Admin.
  Tìm shell từ môi trường hoặc tài khoản hệ thống, ưu tiên Bash khi mặc
  định là sh; lỗi khởi chạy thì thử Bash rồi sh. Không thêm dependency;
  tra tài khoản có bộ đệm giới hạn. Scrollback cố định 3.500 dòng, touch
  luôn theo chế độ mouse của terminal; xoá hai tuỳ chọn và bỏ ảnh hưởng
  của giá trị cũ trong localStorage. Giữ IME, TUI và dữ liệu phiên.
- `src/features/dashboard/`: CPU trả uptime hệ thống và hiển thị
  ngày:giờ:phút:giây, có nhãn English/Tiếng Việt. `src/features/files/`:
  đồng bộ dialog hành động, xác nhận, thông báo, copy path và Properties;
  dùng text an toàn cho tên file, giữ Tab/Escape/focus và bám visualViewport
  phía trên bàn phím. Chặn gửi tạo file lặp, huỷ request khi đóng và bỏ
  phản hồi cũ để không đóng nhầm dialog mới. `README.md` cập nhật hành vi.
- Kiểm chứng cục bộ: fmt và Clippy `-D warnings` đạt; **113 test Rust** và
  **144 test Node** đạt. Chromium từ MiniJinja thật kiểm tra ba hàng, kích
  thước/khoảng cách, nhấn giữ/modifier, IME, xoay/zoom, theme và dialog trên
  viewport hẹp/ngắn; File Manager kiểm tra thêm keyboard chỉ đổi visual
  viewport, tên Unicode/HTML và huỷ tác vụ tạo file đang chờ.
- Build release Linux x64 musl static PIE stripped thành công, binary
  **10.738.136 byte** chép ra `./winmng` ngoài Git; không có interpreter
  hoặc thư viện `NEEDED`. Với chính binary này, standalone, Chromium mobile,
  Remote Chromium, relay browser, HTTPS và terminal flow-control smoke đều
  đạt. Native X11 trực tiếp và qua relay đạt, gồm capture display sẵn có,
  Unicode/clipboard, input khi video nghẽn và từ chối tạo X11 mới.
- Đã khởi động lại bản kiểm tra tại `http://127.0.0.1:8767` bằng cùng thư
  mục dữ liệu tạm, HTTP login/CSS 200 và hash process trùng `./winmng`.
  Không thay đổi dữ liệu thật. Chưa kiểm chứng thiết bị Android, runtime
  Windows/ARM64 hoặc tạo Wayland thực tế (máy thiếu sway/grim/foot).

## Sửa mở bàn phím Remote, thu nhỏ phím và bỏ tạo màn hình ảo — 2026-12-11

- Tiếp tục thay đổi đang dở của session trước. `monitor.html`: giữ textarea
  nhận IME luôn editable; focus ngay trong thao tác nhả touch/pen có user
  activation và chặn click tương thích để không bật/tắt hai lần. Khi bàn
  phím chưa xuất hiện, chạm lại sẽ thử focus lại; giữ xử lý đóng bằng Android
  Back, blur, xoay/zoom và đường click cho chuột/accessibility.
- Hai hàng phím dưới trở về chiều cao 30 px, font 11 px và nút gọn; giữ hàng
  điều khiển trên, Up ngay trên Down, khoảng cách hai cạnh 12 px, trạng thái
  Ctrl/Alt/Shift và nhấn giữ phím điều hướng.
- `src/features/monitor/{backend,remote_linux}.rs`, `src/config.rs`: xoá
  hoàn toàn manager tạo desktop, `remote_session.rs`, API session, metadata
  desktop ảo và lệnh startup. Bỏ UI tạo phiên/log/startup khỏi Remote và
  Settings, đồng bộ `static/settings.js`, README và test. Capture/input/
  clipboard desktop X11/Wayland có sẵn và Windows session vẫn hoạt động.
  Trường cấu hình startup/extension cũ được giữ nguyên khi tải hoặc cập nhật
  `config.json`; cấu hình mặc định và API mới không còn trường startup.
- Kiểm chứng cục bộ: fmt, Clippy `-D warnings`, **113 test Rust** và **147
  test Node** đạt. Chromium từ MiniJinja thật kiểm tra trusted touch release
  và click chuột, tiếng Việt/emoji ngay khi không có display, giữ focus sau
  lỗi capture, một toggle mỗi chạm, phím gọn, modifier/nhấn giữ và viewport.
- Build release Linux x64 musl thành công; ELF static PIE stripped
  **10.619.368 byte**, không có interpreter hoặc thư viện `NEEDED`, chép ra
  `./winmng` ngoài Git. Standalone, Chromium mobile tổng thể, Remote Chromium,
  HTTPS và relay browser smoke đạt bằng chính binary mới; API tạo X11/
  Wayland và quản lý session đều trả 404, capabilities không quảng bá sessions.
  Native X11 trực tiếp và qua outbound relay đạt capture/input/Unicode/
  clipboard, nhả nút khi ngắt và điều khiển khi video TCP nghẽn hơn 6 giây.
- Đã khởi động lại bản kiểm tra tại `http://127.0.0.1:8767` bằng cùng thư
  mục dữ liệu tạm; login/CSS/settings JS trả HTTP 200, hash process trùng
  binary release và `./winmng`. Không thay đổi dữ liệu/cấu hình thật. Chưa
  kiểm chứng bàn phím Android trên thiết bị thật, runtime Windows/ARM64 hoặc
  CI đa target trong lượt này.

## Remote tự dò backend, thanh bên và bàn phím fullscreen — 2026-12-11

- `src/features/monitor/monitor.html`: bỏ chọn capture backend, thay hàng
  điều khiển bằng thanh bên gọn kiểu noVNC với đúng năm nút Settings,
  Keyboard, Zoom, Fullscreen và hiện/ẩn phím tắt. Tay nắm sát cạnh màn hình
  vừa thu gọn/mở lại khi bấm, vừa kéo lên/xuống hoặc đổi cạnh trái/phải;
  vị trí và trạng thái được lưu trên trình duyệt. Audio và hướng dẫn chuyển
  vào Settings, cập nhật nội dung hướng dẫn theo thanh bên mới.
- Thanh bên và hai hàng phím tắt có nền trong mờ; nút điều khiển 32 px,
  phím tắt cao 30 px. Khi mở phím tắt gần đáy, thanh bên tự nhích lên vừa
  đủ. Fit và cuộn theo con trỏ dành khoảng trống để đáy desktop hiện phía
  trên phím tắt; giữ Up ngay trên Down, modifier, nhấn giữ và IME Unicode.
- Sửa fullscreen mobile bằng cách fullscreen khung ngoài, giữ khung Remote
  bên trong co theo visualViewport/VirtualKeyboard. Bàn phím mở ở chế độ
  overlay hoặc resize đều cập nhật scale và đưa phím tắt lên trên bàn phím,
  kể cả khi xoay, zoom hoặc có viewport offset; tránh trừ chiều cao IME hai
  lần. Thao tác touch trên các nút giữ user activation và chặn click lặp.
- `src/features/monitor/{backend,remote_linux}.rs`: auto thử Wayland, X11
  rồi GPU/DRM; lỗi dò/capture ban đầu sẽ thử provider tiếp theo. Capture,
  input và clipboard dùng chung provider theo từng browser, có giới hạn
  cache; sau frame thành công, stream giữ provider tới khi kết nối lại.
  Giữ backend lúc nhấn chuột để nhả đúng desktop và gửi full frame khi
  thay đổi kích thước dù tổng số pixel bằng nhau. GPU không tự gửi input
  sang X11 khác. Cấu hình/CLI backend thủ công vẫn tương thích, không ghi
  đè cấu hình thật; `static/settings.js` bỏ lựa chọn backend cũ của browser.
- Cập nhật README và regression test Rust/client. Relay browser fixture
  dùng GPU card không tồn tại để kiểm tra headless độc lập với DRM thật
  trên host; native fixture có Wayland lỗi để xác minh auto fallback X11.
- Kiểm chứng cục bộ: fmt, Clippy `-D warnings`, **119 test Rust** và **147
  test Node** đạt. Chromium kiểm tra fullscreen thật cùng geometry IME
  giả lập, kéo/đổi cạnh/thu gọn thanh bên, transparency, phím tắt, vùng đáy
  desktop, viewport 280×180, IME tiếng Việt/emoji và hàng đợi input.
- Release Linux x64 musl static PIE stripped **10.639.848 byte** được chép
  ra `./winmg` theo yêu cầu và `./winmng`, cả hai ngoài Git; không có
  interpreter hoặc thư viện `NEEDED`. Standalone, mobile browser, Remote
  browser, HTTPS và relay browser smoke đạt. Native X11 auto trực tiếp và
  explicit X11 qua outbound
  relay đạt capture/input/Unicode/clipboard; input vẫn đáp ứng khi video TCP
  nghẽn hơn 6 giây. Mọi kiểm tra dùng dữ liệu tạm.
- Khởi động lại bản kiểm tra tại `http://127.0.0.1:8767` với cùng thư mục
  dữ liệu tạm; login, CSS và Settings JS trả HTTP 200, hash process trùng
  release và hai binary tại gốc dự án. Không đổi dữ liệu hay server thật.
  Chưa kiểm chứng IME Android trên thiết bị thật, runtime Windows/ARM64
  hoặc CI đa target trong lượt này.

## Review độc lập: View only và nhả chuột HTTP lỗi — 2026-12-13

- Chỉ review dòng đầu UTODO về View only/con trỏ nhỏ có gạch chéo,
  từ diff worker 61fe26b..bce8206; chia thêm agent review độc lập.
- Tìm và tái hiện lỗi HTTP mouseup thất bại vẫn xoá theo dõi nút giữ,
  và cleanup lỗi vẫn lưu allow_input:false, có thể để chuột host bị giữ.
  monitor.html chỉ xoá press sau release HTTP thành công, thử cleanup tối
  đa ba lần có timeout; lỗi còn lại chặn lưu, báo trạng thái và khôi phục
  chế độ đã xác nhận. Save đồng thời chờ cleanup; lỗi cũ không chặn lần
  thử sau. Press bị HTTP từ chối không cần cleanup; press cũ chưa nhả vẫn
  được giữ nếu press mới thất bại. Hover bút cập nhật con trỏ như chuột.
- Thêm tám regression trong tests/remote_view_only.test.cjs cho lỗi
  HTTP/network, retry/hết lượt, save cạnh tranh, release đang chờ và
  press thất bại. Chromium client nhúng kiểm thêm pen và lỗi release,
  rollback, retry qua switch thật, API settings thật với dữ liệu tạm.
- Kiểm chứng cuối: fmt, Clippy -D warnings, 142 test Rust tuần tự và
  213 test Node đạt. Release GNU và x64 musl đều build/chạy thành công,
  đạt View only Chromium, standalone và native fault injection bổ sung
  bằng client VM + API thật + Xvfb/Xlib: nhả chuột trước khi lưu false,
  retry sau ba lỗi, HTTP403 và WS disconnect nhả nút sau khi tắt input.
  GNU HTTPS/WSS đạt; native X11 trực tiếp đạt trước lần chỉnh tracking
  cuối, musl native qua relay đạt lại trên bản cuối (video nghẽn 6 giây).
- Bản musl cuối static PIE stripped, 10.770.952 byte, không interpreter
  hay NEEDED, đã chép ra ./winmng ngoài Git và restart preview cùng root
  tạm tại http://127.0.0.1:8767, PID 458202. Login/CSS/settings JS HTTP200;
  hash process khớp binary cuối, config tạm không đổi, không dùng dữ liệu
  thật. Chỉ xoá đúng dòng UTODO đã review, không nhận tác vụ kế tiếp.
- Full HTTP browser smoke vẫn lỗi CDP Page.navigate của môi trường;
  Chromium dùng toàn bộ client nhúng trên trang file bảo mật đạt cả hai
  binary. Không khẳng định Android thật, Windows/ARM64 hoặc hosted CI đã
  được kiểm chứng trong lượt này.

## Worker: hộp chọn đường dẫn File Manager dùng chung — 2026-12-13

- Chỉ hoàn thành dòng tác vụ đầu tiên bắt đầu bằng "- " trong UTODO.md;
  giữ nguyên toàn bộ UTODO để reviewer xử lý, không nhận tác vụ kế tiếp.
- static/file-picker.js và file-picker.css cung cấp WinMNGFiles.pick với
  mode file/directory/any và thư mục ban đầu. Mọi tab dùng base.html và
  iframe module cùng origin gọi được; chỉ Select trả path/name/isDirectory,
  Cancel/đóng trả null. Bấm file đánh dấu, bấm folder vào trong rồi chọn
  folder hiện tại. Có tạo file/folder, rename, upload, nhập path, lên cấp,
  danh sách ổ đĩa và phân trang tối đa 100 nút mỗi trang.
- Nhúng hai asset qua src/assets.rs; giữ client nguồn. Module manifest
  type file/directory/folder có Browse, lưu path qua luồng cấu hình sẵn có;
  gui_frame tải script chung, README ghi API/mode/cancel/iframe. Không thêm
  dependency hoặc module ví dụ, không thay đổi dữ liệu/cấu hình thật.
- files/backend.rs bổ sung POST create dùng safe_child, create_new/create_dir
  không ghi đè và POST pick kiểm tra lại đường dẫn, kiểu regular file/folder
  trước trả kết quả; metadata không mở FIFO/device hoặc duyệt đệ quy folder.
  Ba test Rust bao phủ Unicode/nháy/backslash Unix, trùng tên, traversal,
  symlink, mode sai, file mất và kiểu đặc biệt.
- Review độc lập phát hiện và sửa overlap khi mutation refresh đang chờ,
  cùng rename dùng nhầm selection mới: giữ busy qua refresh, giữ target
  ban đầu và đóng form cũ khi đổi selection. Cancel huỷ request và bỏ qua
  phản hồi cũ, giới hạn một picker mỗi tab và upload tuần tự tối đa 128 file.
  Native dialog giữ focus/IME, Android Back qua cancel, visualViewport
  resize/scroll theo bàn phím/zoom/xoay; Select/Cancel bám vùng nhìn thấy.
- Kiểm chứng cục bộ: fmt, Clippy -D warnings, 145 test Rust và 217 test Node
  đạt. Release GNU và Linux x64 musl build/chạy thành công, standalone đạt
  cả hai. Chromium từ toàn bộ client nhúng + API thật đạt direct và outbound
  relay cho cả hai binary: file/folder confirmation, create/rename/upload,
  Unicode/HTML an toàn, không ghi đè khi create, mutation refresh/stale
  rename, cancel đang composition, request cũ, validation khi file mất,
  iframe, theme/language và hình học 390/320/280x180, IME offset 300x240.
  Test mới: tests/files_picker_integration.test.cjs và
  tests/files_picker_browser_smoke.cjs.
- Bản musl static PIE stripped 10.820.104 byte, không interpreter/NEEDED,
  chép ra ./winmng ngoài Git. Restart preview cùng root tạm tại
  http://127.0.0.1:8767, PID 753820; config không đổi, hash process trùng
  release, login/picker JS/CSS/style/settings JS HTTP200 và API mới yêu cầu
  xác thực HTTP401. Không dùng dữ liệu thật.
- files_dialogs_browser_smoke vẫn timeout CDP Page.navigate của host trước
  assertion; smoke picker dùng trang file chứa client nhúng đầy đủ và API
  bridge xác thực, mọi API vẫn đi qua binary thật/relay thật. Không khẳng định
  Android vật lý, Windows/ARM64 runtime hoặc hosted CI đã được test.

## Review độc lập: hộp chọn đường dẫn File Manager — 2026-12-13

- Chỉ review tác vụ đầu UTODO về hộp chọn file/thư mục dùng chung, từ
  diff ccfc2ef..be7aab2; agent thứ hai kiểm tra frontend, IME và backend.
- Tái hiện lỗi nhãn Select giữ khoảng trắng trong tên đổi mới dù backend
  đã trim; static/file-picker.js lấy tên từ path trả về. Regression Chromium
  thất bại trước sửa và đạt sau build release (commit 671c9a4).
- tests/files_picker_browser_smoke.cjs kiểm thêm phân trang 205 file, giữ
  selection qua trang, xác thực API mới, mode directory và AbortSignal
  của caller (361fdfc). Không thấy blocker khác trong phạm vi tác vụ.
- Kiểm chứng cuối cục bộ: fmt, Clippy -D warnings, 145 Rust test và 217
  Node test đạt. Build GNU/musl release và standalone đạt; picker Chromium
  client nhúng + API thật trực tiếp/outbound relay đạt với cả hai binary.
  Agent kiểm thêm IME tiếng Việt native + Enter không gửi form khi ghép.
- Binary musl static PIE stripped 10.820.104 byte, không INTERP/NEEDED,
  chép ra ./winmng ngoài Git. Preview mới PID 1024619 chạy cùng root tạm
  tại http://127.0.0.1:8767; hash process khớp release, config không đổi,
  login/asset HTTP200 và API picker chưa xác thực HTTP401. Không dùng
  dữ liệu thật; chỉ xóa đúng dòng đầu UTODO đã review, không nhận việc sau.
- General browser smoke vẫn timeout CDP Page.navigate của host; thử initial
  URL HTTP/localhost cũng blank. Suite picker dùng trang file với toàn bộ
  client nhúng và bridge tới API thật; chưa xác minh HTTP browser cookie/
  tải CSS native trên host, Android vật lý, runtime Windows/ARM64 hoặc CI.

## Worker: giảm trễ ảnh Remote sau ACK chậm — 2026-12-13

- Chỉ xử lý dòng đầu bắt đầu bằng "- " trong UTODO.md: fix lag remote
  desktop. Giữ nguyên từng byte UTODO để reviewer xử lý; không nhận việc sau.
- Tái hiện trên release cũ bằng Xvfb/Xlib thật: giữ ACK một giây, đổi
  desktop xanh sang đỏ, ảnh H.264 tiếp theo vẫn xanh (RGB 1,255,1). Parser
  Annex-B cũ cần AUD của ảnh sau, giữ ảnh đã mã hóa cũ qua cả vòng ACK.
- src/features/monitor/remote_codec.rs: FFmpeg xuất H.264/H.265 qua AVI trong
  pipe nội bộ, lấy packet theo độ dài chính xác; giữ Annex-B/keyframe/profile
  cho browser, AV1 giữ IVF. Parser giới hạn video 24 MiB/metadata 64 KiB,
  xử lý header/packet phân mảnh, padding lẻ, JUNK/index và RIFF/AVIX. Không
  suy đoán ranh giới bằng khoảng nghỉ hoặc kích thước read; không thêm dependency.
- backend.rs và Encoder giữ tối đa một ảnh đầu vào đang chờ output, chờ
  có giới hạn ba giây để lấy output ngay trong cùng capture tick. Không nạp
  ảnh tương lai vào encoder; native capture tiếp tục được drain khi chờ ACK,
  delta/reference frame giữ đúng thứ tự. Route/giao thức/client không đổi.
- tests/native_remote_smoke.cjs thêm hai lần giữ ACK một giây cho từng
  libx264/libx265/libaom-av1, đổi màu và kiểm ảnh đầu tiên sau ACK, timestamp
  mới và giải mã cùng đầy đủ reference frame bằng FFmpeg độc lập. Test cũ
  thất bại trước sửa, đạt sau sửa. Rust test kiểm single-submit/output với
  mọi preset CPU được quảng bá, timeout khi encoder nhận input không xuất
  ảnh và giải phóng process. README ghi hành vi video mới.
- Kiểm chứng cuối cục bộ: fmt, Clippy -D warnings, 147 Rust test tuần tự
  và 217 Node test đạt. GNU/musl release đều build và standalone đạt. GNU
  native X11 trực tiếp + outbound relay, musl native qua relay đạt toàn bộ
  input/Unicode/clipboard, hai browser, disconnect release, video TCP nghẽn
  hơn sáu giây và phục hồi cùng socket. Ba codec đều gửi ảnh mới sau ACK;
  thời gian phục hồi đo được 50–356 ms ở FPS 10, gồm capture/encode.
- Chromium thật trên payload native đạt H.264/AV1 với GNU trực tiếp và
  musl qua relay; trình duyệt host không hỗ trợ H.265, FFmpeg độc lập đã
  giải mã H.265. GNU live resize 64→65 JPEG→64 H.264/keyframe mới đạt.
- Bản musl static PIE stripped 10.820.104 byte, không INTERP/NEEDED, chép
  ra ./winmng ngoài Git. Restart preview cùng root tạm tại
  http://127.0.0.1:8767, PID 1255626; login/style/settings/picker HTTP200,
  hash process khớp release và ./winmng; config tạm không đổi, không dùng
  dữ liệu thật. Checkpoint: 237c3cf, 1bce570, 155de0e.
- Giới hạn: giữ flow một frame chờ ACK để tránh backlog nên FPS trên WAN
  vẫn phụ thuộc RTT; bản sửa loại bỏ ảnh cũ bị giữ trong encoder. Chưa chạy
  hardware encoder, rollover AVI rất dài, Android vật lý, runtime Windows/
  ARM64 hoặc hosted CI. Không chạy lại general HTTP browser navigation vốn
  timeout trên host; WebCodecs smoke dùng trang file bảo mật với client nhúng.

## Review: hoàn tất sửa lag Remote Desktop — 2026-12-13

- Chỉ review dòng đầu `- fix lag remote desktop` trong UTODO: đọc diff các
  commit worker, chia agent độc lập audit codec/bounds, pipeline ACK và thử
  browser; không phát hiện blocker. Bỏ đúng dòng này sau kiểm chứng, không
  sửa/reorder các dòng còn lại hoặc nhận tác vụ tiếp theo. STATUS có DONE
  và gộp dưới 100 dòng; giữ nguyên lịch sử kiểm chứng worker phía trên.
- `tests/native_remote_smoke.cjs`, commit `932024f`: thêm assertion ảnh đầu
  tiên sau ACK phải tới dưới ba giây, ngoài kiểm pixel/timestamp mới và
  giữ đủ reference frame. Không còn chỉ in latency mà không kiểm giới hạn.
- Reviewer chạy fmt, Clippy `-D warnings`, **147 Rust test** tuần tự và
  **217 Node test**, build release GNU/x64 musl, standalone cả hai và
  HTTPS/WSS/HTTPS relay GNU: đều đạt. Agent độc lập thử pipe FFmpeg thật
  H.264/H.265 1920×1080, 40 ảnh từng submit/output và idle một giây: đạt.
- GNU native X11 trực tiếp và musl qua outbound relay đều đạt hai lần
  ACK hold một giây với H.264/H.265/AV1: ảnh đầu có pixel/timestamp mới,
  phục hồi **50–204 ms**. Input/Unicode/clipboard, hai controller, disconnect
  release và TCP video nghẽn hơn sáu giây vẫn đáp ứng input **25–28 ms**,
  phục hồi ảnh mới cùng socket. Musl live resize 64→65 JPEG→64 keyframe đạt.
- Chromium thật với renderer nhúng và payload native đạt H.264/AV1/key/delta
  và ACK từng frame trực tiếp/relay; H.265 browser không hỗ trợ, FFmpeg
  độc lập giải mã đạt. General HTTP browser smoke đã thử lại nhưng timeout
  CDP Page.navigate trước assertion; control bằng server Node HTTP đơn giản
  cũng lỗi tương tự, kể cả no-proxy. Không ghi nhận full browser smoke đạt.
- Musl stripped static PIE **10.820.104 byte**, không INTERP/NEEDED. Restart
  preview bằng release đã review tại `http://127.0.0.1:8767`, PID **1371230**,
  cùng root tạm `/tmp/fmngweb-build-preview-g6Py8I/data`; login/CSS/settings/
  picker JS HTTP200, hash process/release/`./winmng` khớp, config tạm không
  đổi. Không dùng dữ liệu thật hoặc commit binary/generated file.
- Giới hạn còn lại: FPS trên WAN vẫn theo RTT của flow một frame chờ ACK;
  chưa chạy GPU encoder vật lý, AVI rollover dài, Android thật, Windows/
  ARM64 runtime hoặc hosted CI. Không lấy cross-build làm runtime test.

## Module Store: kho module, drawer động và QEMU — 2026-12-13

- Worker chỉ lấy dòng dash đầu UTODO: Store thay nhãn App Modules, giữ route cũ;
  không sửa UTODO và không lấy tác vụ kế tiếp. Backend tải danh mục HTTP(S),
  static/Worker/GitHub/raw và manifest trực tiếp, giới hạn bộ nhớ/kích thước/
  tác vụ; stage package trước khi swap. Kiểm tra ID/version/SHA và expected
  installed version, từ chối nguồn khác, ghi metadata nguồn cùng stage.
- Client Store tìm/lưu nguồn, chọn phiên bản, cài/cập nhật/gỡ; drawer chia
  builtin cố định và tab module động có kéo sắp xếp, kéo đổi rộng, bàn phím
  và mobile. Tên Unicode được gán qua DOM. Loại bỏ phản hồi cũ khi đang
  mutation và đồng bộ sau gỡ/cài, giữ JSON/ZIP và manifest action hiện có.
- Module QEMU là package ngoài modules/qemu, không nhúng hay tự tạo module.
  Adapter Rust dò x64/ARM/PowerPC, CPU/machine/accel và chạy process có giới
  hạn, chọn port VNC loopback khả dụng, WebSocket có xác thực/hai viewer.
  GUI riêng raw RFB, chuột/phím ASCII/mobile/fullscreen; cấu hình CPU feature,
  RAM, disk/cache, kernel/initrd, mạng/audio/USB/virtio/VGA/EGL VirGL.
- Kiểm chứng ở checkpoint worker: GNU release đã build/chạy; Rust155, Node232,
  Clippy, store HTTP qua python3 -m http.server, store Chromium direct/relay,
  standalone/module package/HTTPS/relay đạt. QEMU thật TCG khởi động BIOS
  và phản hồi bàn phím qua RFB; viewer Chromium và review cuối đang làm.
  Kết quả/giới hạn cuối nằm trong mục review độc lập bên dưới.


## Review độc lập Module Store, drawer và QEMU — 2026-12-13

- Chỉ xử lý tác vụ đầu UTODO; đọc diff và chia ba agent review Store,
  drawer và QEMU. Sửa các lỗi nhỏ theo commit riêng: manifest trực tiếp
  có trường versions bị hiểu nhầm; drawer không refresh sau history restore;
  iframe thiếu quyền fullscreen; danh sách CPU lẫn CPUID flags và bỏ alias
  PPC hợp lệ. Regression mới tái hiện được lỗi trên release trước sửa.
- GUI QEMU dùng đúng WinMNGFiles.pick, giải mã từng phần raw RFB để tránh
  sao chép cả framebuffer theo mỗi gói, giới hạn wire buffer 2 MiB; bỏ event
  socket cũ, thu hồi frame/held key/modifier/repeat timer khi ngắt/mất focus.
  Composition chỉ gửi ASCII lúc commit, không gửi Enter/Backspace lặp.
  Bổ sung 12 regression chạy trực tiếp script GUI và Chromium thực tế.
- modules/qemu/package.cjs xuất ZIP có thể tái lập và catalog SHA-256, chỉ
  chứa manifest/gui nguồn; từ chối ghi đè output. README giải thích cài
  QEMU, publish static/Worker, phiên bản, cấu hình, viewer và giới hạn audio.
  Kho xuất thực tế đã cài qua Python HTTP -> Store trên release musl;
  so GUI byte-for-byte và gỡ thành công, chỉ dùng root tạm.
- Kiểm chứng source cuối: fmt/rustfmt, Clippy -D warnings, 155 test Rust
  tuần tự và 247 test Node không skip. Build release GNU/x64 musl đạt.
  GNU đạt store API/Python HTTP, module package, standalone, HTTPS, relay,
  Store/drawer Chromium direct/relay và QEMU runtime/Chromium. Musl đạt
  standalone, store API, Store/drawer Chromium relay và QEMU runtime/Chromium.
  QEMU thật x86 TCG chuyển màn xanh sang đỏ chỉ khi nhận ASCII Z; kiểm
  ARM64/PPC/PPC64 guest startup/stop, path đặc biệt, hai viewer/nhả permit,
  network/USB/virtio, restart/uninstall và đóng TCP listener. Browser kiểm
  thêm IME ASCII, reconnect, fullscreen gesture và viewer hẹp.
- Musl ELF static PIE stripped, không có interpreter/NEEDED. Chép binary
  ra ./winmng ngoài Git, restart cùng root tạm tại http://127.0.0.1:8767,
  PID 1914339; login/CSS/settings/navigation HTTP200, SHA process khớp
  release, config/auth/identity tạm giữ nguyên. Không đổi dữ liệu thật.
- Browser fixture dùng client/asset thật qua trang file bảo mật và bridge
  HTTP/WS có xác thực vì lỗi HTTP navigation Chromium của host. Chưa kiểm
  Android thật, manager Windows/macOS/ARM native, CI hosted, hardware accel,
  VirGL hoặc guest audio; không coi guest emulation là native runtime.
  Không phát hiện blocker còn lại trong phạm vi review; ghi DONE trong
  STATUS dưới 100 dòng và chỉ bỏ đúng dòng dash đầu UTODO, giữ phần còn lại.

## 2026-12-20 – Relay UI tiếng Anh theo theme WinMNG, admin page và dọn máy offline

- `src/ui/relay_home.html`, `src/ui/relay_settings.html`, `src/ui/relay_admin.html`
  (mới) viết lại hoàn toàn bằng tiếng Anh trên theme riêng của WinMNG
  (`static/style.css` + `static/settings.js`), bỏ Tabler. Trang chủ tự làm mới
  mỗi 12 giây (`PAGE_REFRESH_MS`) và kiểm tra từng máy cách nhau 300 ms
  (`PAGE_STAGGER_MS`) để tránh dồn tải relay.
- `/settings` là trang cấu hình cho người dùng (ngôn ngữ, giao diện sáng/tối),
  cuối trang có nút vào `/admin`. `/admin` yêu cầu mật khẩu quản trị, cho xem
  danh sách máy, xoá máy offline và đổi HTTP / HTTPS.
- `src/relay.rs`: thêm `/api/stats` (tổng/online/offline, uptime, chu kỳ làm
  mới, độ trễ so le, thời hạn giữ 20 ngày); thêm `DELETE /api/clients/{id}`
  (chỉ admin, từ chối máy đang online); `/api/clients` trả thêm
  `first_seen`, cho tra cứu theo ID chính xác. Máy offline quá 20 ngày bị xoá
  khỏi state khi lưu/đọc. Đăng ký máy mới được so le 300 ms, tối đa 10 phút.
- `src/features/settings/settings.html`: bỏ mục HTTP / HTTPS của máy (đã
  chuyển sang trang admin relay), thêm thẻ "Relay administration" trỏ `/admin`.
  `static/settings.js`: dùng chung lựa chọn ngôn ngữ cho relay và manager, thêm
  helper `registration(delay)` có giới hạn.
- `src/assets.rs` nhúng thêm `RELAY_ADMIN`.
- Kiểm chứng: `cargo fmt --check`, Clippy `-D warnings`, 189 test Rust và 285
  test Node (2 skip) đạt; `relay_smoke` đạt (stats, admin list/delete, từ chối
  xoá máy online); `browser_smoke` đạt; `relay_browser_smoke` cập nhật bước
  Settings. Chạy thử binary debug tại http://127.0.0.1:8799 với root tạm
  `/tmp/opencode/relay-v2`, chụp ảnh Chrome xác nhận Home/Settings/Admin,
  giao diện tối và mobile không lỗi JS.
- Sửa responsive relay (theo phản hồi người dùng): topbar `.navbar.relay-navbar`
  kéo dài toàn chiều ngang (bỏ giới hạn 900px và bo góc của theme chung).
  `.relay-main` dùng `box-sizing: border-box; width: 100%; max-width: …` thay
  cho `width: min(…,100%)` nên không còn tràn ngang do padding. Mobile: ô tìm
  kiếm và nút Search chiếm hết chiều rộng, nút "Vào máy" thêm `box-sizing`
  để không tràn khỏi card, input dùng `font-size: 16px` để tránh bị
  Safari/iOS tự zoom khi focus, nav cho phép xuống dòng. Đo bằng Chrome
  headless cỡ 390×844: `scrollWidth` bằng `clientWidth` (390) ở cả Home,
  Settings và Admin, không còn phần tử tràn.

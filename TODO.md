# WinMNG — công việc và kiểm chứng còn lại

## Cập nhật nền và Remote mobile v2.0.14 — đã phát hành 2026-12-24

- [x] MSI silent trên Windows x64/ARM64: cài mới và nâng cấp service từ v2.0.1
  sau khi CMD thoát hoặc đóng ConPTY, tự restart, giữ lựa chọn và dữ liệu.
- [x] Kéo hai-chạm không click trước, cuộn hai ngón và zoom 600%. Kiểm tra
  Chromium và sự kiện X11 trực tiếp/qua relay, cả hủy thao tác và click trễ.
- [x] Phát hành tag `v2.0.14` tại `68be247` với 8 tệp binary/bộ cài, giữ bản cũ.
- [x] Xác minh 8 tệp tải công khai sau khi CI `51400139695`/`51400139927`
  hoàn tất, đối chiếu MSI tự khởi động cùng Windows, thử cài/gỡ Linux x64.
- [x] Remote Desktop: 6s connect timeout, 12s first-frame timeout, reconnect 2s.
- [x] Giảm độ trễ giữ phím Remote từ 400 ms xuống 200 ms; lặp lại 70 ms.
- [ ] Kiểm tra đầu cuối tự restart bản chỉ chạy console trên Windows; thử kéo
  bằng điện thoại Android/iOS vật lý và trên desktop Windows.
- [ ] Kiểm tra khôi phục khi nghẽn video quá timeout 5 giây: stress hiện đòi
  giữ cùng socket hơn 6 giây, trong khi phía gửi đã bắt đầu đóng kết nối.
- [ ] Workflow `native-client.yml` riêng thiếu workspace `client/` từ `04c6af2`.

## Cập nhật nền và Remote mobile v2.0.13 — đã phát hành 2026-12-23

- [x] Sai mật khẩu 5 lần khóa 120 giây, không gia hạn do request bị chặn,
  tự mở/reset; manager và relay admin có bộ đếm độc lập theo peer TCP.
- [x] Đếm kết quả xác minh trong worker kể cả request hủy; giới hạn bộ đếm,
  body login/settings và xác thực settings trước khi đọc body.
- [x] Thu hồi WebSocket terminal/desktop/input/metrics/QEMU khi logout,
  eviction hoặc hết phiên; bootstrap local-only trước khi đăng ký relay.
- [x] Giữ IP thật, lọc credential riêng của relay và cookie admin dự trữ.
- [x] Trần control socket suốt vòng đời, deadline hello tuyệt đối và trần tạo
  bản ghi mới; không xóa ID/state đang có để lấy chỗ.
- [x] 303 Rust, 378 Node đạt (2 skip), debug build, smoke 120 giây thực,
  Chromium khóa/direct/relay và H.264 Rust qua relay đạt.
- [x] Bỏ từng module và bỏ toàn bộ: cả 7 cấu hình qua Clippy nghiêm ngặt,
  kiểm tra HTTP/template/navigation và registry sinh tự động.
- [x] Build lại bản đầy đủ, chạy debug mới cùng root tạm tại
  `http://127.0.0.1:28765/login` (HTTP 200); cấu hình giữ nguyên từng byte.
- [x] Push mã/tag v2.0.12 tại `76bb96e`, xác minh CI bốn target và tám tài sản
  binary/bộ cài, công bố latest; không sửa tag/release cũ.
- [x] Workflow bộ cài sau công bố `51282438432` đạt; tải/xác minh lại tám tài sản
  cuối, đối chiếu bốn bộ cài với artifact CI và thử bộ cài Linux x64 bằng dữ liệu tạm.
- [ ] Tách origin quản trị và từng manager; không coi cookie Path/header
  filtering là cách ly máy không đáng tin. Xem `SECURITY.md`.
- [ ] Metadata IP khách qua relay có xác thực/cấu hình proxy tin cậy để tách
  bộ đếm khách; hiện dùng IP forwarder, có thể khóa chung nhiều người.
- [ ] Xác minh runtime Windows/MSVC/ARM64, bfcache thật và thiết bị vật lý cho
  chính thay đổi bảo mật; không suy ra runtime chỉ từ cross-check Linux.

## v2.0.11 đã phát hành

- [x] Encoder H.264 CPU thuần Rust; `auto`/`cpu`/`rust` không cần FFmpeg.
- [x] Quality H.264 điều khiển QP thật; chỉnh thủ công tắt Fast.
- [x] Tối ưu RGB damage/JPEG scratch và FPS nhỏ tùy chọn.
- [x] Kiểm tra debug binary mới, capture/browser thật và direct/relay.
- [x] Đo Fast bằng cùng fixture; không suy ra hiệu năng từ thay codec.
- [x] Push bản mới, CI bốn target, xác minh binary/installer và công bố release.
- [x] Xác minh lại bộ cài cuối sau workflow tự chạy khi công bố release.

v2.0.10 đã phát hành và xác minh đủ tám tài sản; các ghi chép bên dưới là
lịch sử của lượt sửa trước, không phải trạng thái phát hành hiện tại.

## Đang sửa: terminal / remote desktop — 2026-12-22

- [x] Khôi phục JPEG/TurboJPEG và H.264 qua FFmpeg tùy chọn; bỏ bản thử
  nghiệm gửi BGRA thô không tương thích với trình duyệt.
- [x] Giữ codec, encoder, preset và Fast mode; kiểm tra lưu/đọc cấu hình
  cùng decoder phía trình duyệt. Fast mode là cấu hình, không bảo đảm 120 FPS.
- [x] Relay phải giữ nguyên kiểu text/binary của WebSocket; không đưa JSON
  điều khiển vào dữ liệu terminal hoặc bộ giải mã ảnh.
- [x] Thay chờ ACK từng gói bằng cửa sổ truyền hai chiều có giới hạn; burst
  ACK và message lớn không được làm đóng tunnel hợp lệ.
- [x] Sửa mã shell Windows (CMD UTF-8, metadata ConPTY), byte ACK và gom ACK;
  regression client/xterm và PTY Linux đạt.
- [ ] Chạy `shell_windows_smoke.cjs` trên Windows thật để xác nhận Unicode/
  IME, resize và phản hồi đầu vào. Cross-check không thay runtime Windows.
- [x] Build debug, chạy bằng dữ liệu tạm và kiểm tra HTTP/browser/relay.
- [x] Sửa session agent Windows tái dùng sai cổng khiến Remote không vào được;
  đặt reconnect luồng hình/input thành 2 giây, thêm regression.
- [x] Sửa trần gói desktop qua relay không đồng bộ 16/24 MiB; kiểm tra browser
  thật hiển thị frame, idle và khôi phục ảnh sau reconnect trực tiếp/qua relay.

Kiểm chứng cuối: 242 test Rust; 337 test Node đạt, 2 skip; Chromium/capture thật
đạt trực tiếp/qua relay, reconnect khoảng 2,01 giây. Các lượt JPEG, H.264 CPU
FFmpeg và shell tải lớn qua relay đạt. Server debug mới đã chạy với dữ liệu
tạm: `http://127.0.0.1:28765` (`/login` HTTP 200). Windows thật vẫn chưa thử.

## Các phần đã có, cần giữ

- Backend Rust; HTML/CSS nhúng trong binary, giữ nguyên mã client nguồn.
- Relay HTTP/WebSocket, lỗi proxy dạng JSON và danh sách máy online/offline.
- API thông tin hệ thống và hiển thị thông tin trên trang quản lý.
- Cấu hình thông báo Telegram/Discord, trang log quản trị relay và `/health`.
- Terminal nhiều phiên, quyền điều khiển, reconnect và flow control có giới hạn.
- Installer Linux/Windows và workflow bốn target. Không coi artifact là đã
  kiểm chứng nếu build/test của chính mã nguồn đó chưa đạt.

## Yêu cầu chưa hoàn tất

- [ ] Chuột gốc/relative input, pointer lock và điều khiển game.
- [ ] Kiểm chứng touch injection trên Windows/Linux thật.
- [ ] Đo độ trễ terminal/remote với mạng thực tế; không suy ra tốc độ từ tăng buffer.
- [ ] Kiểm chứng Windows x64/ARM64 và Termux runtime sau các thay đổi.
- [ ] Kiểm chứng cấu hình thông báo với dịch vụ thật khi được phép.
- [ ] Đánh giá tiếp cold start và thông tin IPv6.

Không có mốc dừng tự động. Lượt sửa lỗi đã kết thúc; người dùng sau đó yêu cầu
phát hành mới. Bản 2.0.9 vẫn ở nháp vì CI phát hiện CMD không nhận đường dẫn
terminal_home dạng extended; đang sửa và kiểm tra 2.0.10 trước khi công bố.

# WinMNG — công việc và kiểm chứng còn lại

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

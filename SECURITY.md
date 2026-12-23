# Ghi chú bảo mật

## Phạm vi rà soát 2026-12-23

Rà soát phòng thủ mã đăng nhập, phiên HTTP/WebSocket, chuyển tiếp relay,
bootstrap và giới hạn tài nguyên. Chỉ kiểm tra cục bộ với dữ liệu tạm;
không phải chứng nhận kiểm toán đầy đủ. Các sửa đổi ở đây dành cho v2.0.12,
**không nằm trong binary/tag v2.0.11 đã công bố**. Không thay thuật toán mật mã
hoặc định dạng mật khẩu hiện có.

## Các ranh giới đã gia cố

- `src/auth.rs`: chỉ đếm xác minh mật khẩu sai; lần thứ năm khóa IP kết nối
  trong 120 giây tính từ lần đó. Yêu cầu trong lúc khóa không kéo dài thời hạn;
  đăng nhập đúng hoặc hết khóa đặt lại bộ đếm. Bảng tối đa 4096 IP, không đẩy
  khóa đang còn hạn ra khỏi bảng để nhận IP mới. Khi đầy, IP mới chờ tới lần
  hết hạn gần nhất. Bộ đếm chưa khóa hết hạn sau 120 giây không có lần sai mới.
- Manager và relay admin dùng cùng chính sách nhưng bảng độc lập. Chỉ có một
  worker xác minh mỗi vai trò; kiểm tra, xác minh và ghi nhận kết quả nằm trong
  worker giữ permit, kể cả khi HTTP client ngắt kết nối. Lỗi định dạng, khác
  origin, quá dài và bận không tiêu hao lượt nhập sai.
- `src/ui/login.html`, `src/ui/public.js`, `src/ui/relay_admin.html`: thời hạn
  do server quyết định; refresh không bỏ khóa manager. Đếm ngược Anh/Việt,
  lịch sử/bfcache và chặn gửi lặp; không lưu mật khẩu hay bộ đếm vào storage,
  không tự gửi lại mật khẩu lúc hết khóa. Relay chỉ nhận dạng khóa khi JSON
  có `locked: true`, không nhầm HTTP 429 do server bận.
- `src/relay.rs`: giữ IP TCP thật thay vì ghi đè thành loopback; lọc cookie
  quản trị/credential riêng của relay khỏi HTTP và WS gửi tới manager. Chặn
  manager đặt cookie dành riêng cho relay admin. Lọc credential không tạo ra
  sự cô lập origin (xem bên dưới).
- Cấu hình relay xác thực trước khi đọc JSON và giới hạn 16 KiB; body đăng
  nhập manager/relay giới hạn 32 KiB, vẫn cho chuỗi mật khẩu tối đa 4096 byte
  sau giải mã. Không nới giới hạn upload/stream dành cho manager đã xác thực.
- Relay giữ permit suốt vòng đời control WebSocket, tối đa 2056 kết nối gồm
  tối đa 8 kết nối đang chờ hello. Hello phải hợp lệ trong 10 giây tuyệt đối;
  ping/JSON không liên quan không gia hạn. Chờ stagger vẫn giữ slot toàn cục.
  Tối đa 8192 bản ghi đăng ký mới; ID cũ vẫn kết nối lại được nếu state đã lớn
  hơn trần, không cắt state/xóa ID đang có để lấy chỗ. Pruner offline 18 ngày
  hiện có vẫn hoạt động. Hủy tác vụ giải phóng slot và trạng thái chuyển tiếp.
- Trang/API/lỗi riêng của relay mặc định `Cache-Control: no-store`, `nosniff`
  và `Referrer-Policy: same-origin`; không áp chính sách nội dung này lên phản
  hồi manager. Cookie admin có `Secure` khi relay chạy HTTPS, kể cả thiếu Origin.
- `src/auth.rs` và các entrypoint WS trong `src/features/`: lease hết hạn
  tuyệt đối sau 12 giờ; xóa phiên khi logout/eviction đóng cả socket đã nâng
  cấp. Hủy socket giải phóng controller/permit và bỏ input còn xếp hàng.
  Tác vụ native đã bắt đầu có thể chạy xong; PTY tồn tại độc lập tới khi được
  chủ động kết thúc hoặc server tắt.
- `src/main.rs`: trước khi có mật khẩu, `/login` chỉ cho peer loopback thiết
  lập; relay chưa đăng ký cho tới khi mật khẩu được lưu. Worker công bố trạng
  thái sau khi lưu ngay cả khi request setup bị hủy.

## Phát hiện quan trọng còn mở

### Cao: relay chưa cô lập origin giữa các máy và trang quản trị

HTML/JavaScript do manager cung cấp chạy trên origin của relay, dù nằm ở
đường dẫn riêng. Nó không phải nội dung không đáng tin có thể sandbox bằng
`HttpOnly`, cookie Path hay kiểm tra Origin hiện tại. Cookie lọc ở proxy chỉ
giảm rò rỉ credential tới backend; không ngăn script cùng origin truy cập
trang/API khác trong trình duyệt đã đăng nhập.

**Chưa coi vấn đề này là đã sửa.** Cần thiết kế origin quản trị riêng và
origin riêng cho từng manager, đồng bộ routing/DNS/TLS/cookie/WebSocket trước
khi hỗ trợ máy không đáng tin. Trong mô hình hiện tại, chỉ đăng ký máy tin
cậy, giới hạn người truy cập bằng firewall/proxy có xác thực và đặt token đăng ký;
không vận hành như relay công cộng cho bên bất kỳ đăng ký máy.

### Giới hạn triển khai

- Khóa theo peer TCP, không phải khóa tài khoản toàn cục. NAT/reverse proxy
  hoặc bridge relay có thể làm nhiều người dùng chung khóa; không tự động tin
  `X-Forwarded-For` để tránh giả mạo. Cần metadata được xác thực và cấu hình
  proxy tin cậy để tách từng khách qua relay. IP khác có bộ đếm khác.
- Bộ đếm/phiên ở RAM, không chia sẻ giữa nhiều tiến trình và không tồn tại qua
  restart. Nên có giới hạn lưu lượng bên ngoài cho dịch vụ Internet; khóa mật
  khẩu không thay cho chống DoS ở tầng mạng.
- JSON hello chỉ được parse nếu tối đa 64 KiB, nhưng kiểm tra sau khi thư viện
  WebSocket nhận message. Một frame/message trước xác thực vẫn có thể tới
  33.555.456 byte để giữ tương thích video/legacy; tối đa 8 socket chờ hello
  không phải trần RAM tuyệt đối. Cần giới hạn kết nối/lưu lượng bên ngoài.
- Một reverse proxy có thể biến peer bên ngoài thành loopback. **Khởi tạo
  mật khẩu trước khi công khai qua bất kỳ proxy nào**; kiểm tra loopback không
  phải token bootstrap và không xác minh người dùng ngồi tại máy.
- HTTP vẫn là cấu hình mặc định để giữ tương thích; dữ liệu chỉ được bảo vệ
  trên đường truyền khi dùng HTTPS/WSS hoặc mạng riêng phù hợp. Không mở shell,
  desktop hay trang đăng nhập chưa có TLS trực tiếp ra Internet.
- Một lần capture/encode/input native đã bắt đầu không thể bị ngắt giữa chừng.
  Đóng phiên chặn dữ liệu mới và giải phóng sau tác vụ hiện tại, không hoàn tác
  thao tác đã chấp nhận. Giới hạn buffer không phải trần RAM tuyệt đối của codec.
- Người đã xác thực có quyền quản trị theo tài khoản OS chạy ứng dụng; module
  có thể chạy chương trình và HTML tin cậy. Đây không phải môi trường đa tenant
  cách ly mã của người đã đăng nhập.
- Danh sách máy và metadata từ `/api/clients` hiện công khai để phục vụ trang
  relay. ID máy không phải bí mật hay thông tin xác thực. Token đăng ký chỉ
  hạn chế manager tham gia, **không hạn chế người xem trang/proxy**; trường
  access-token nội bộ hiện chưa có cách bật qua CLI/JSON. Muốn relay riêng tư,
  cần giới hạn mạng hoặc xác thực ở reverse proxy ngoài ứng dụng.

## Kiểm chứng

Các lệnh regression, không dùng dữ liệu thật:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
node --test tests/*.test.cjs
cargo build --locked
node tests/security_smoke.cjs ./target/debug/winmng
CHROMIUM=/usr/bin/google-chrome node tests/login_lockout_browser_smoke.cjs ./target/debug/winmng
node tests/relay_smoke.cjs ./target/debug/winmng
node tests/standalone_smoke.cjs ./target/debug/winmng
```

`security_smoke.cjs` chờ **120 giây thực**, kiểm tra direct/relay, yêu cầu lúc
gần hết hạn không kéo dài khóa, đăng nhập đúng đặt lại và relay chỉ đăng ký
sau local setup. Kết quả đã hoàn tất và giới hạn nền tảng ghi trong `UPDATE.md`;
không suy ra runtime Windows/ARM64 từ kiểm tra Linux cục bộ.

# WinMNG

WinMNG là trình quản lý máy qua web, backend Rust: quản lý file, tiến trình,
terminal PTY/ConPTY, Remote Desktop, module và relay HTTP/WebSocket. HTML, CSS
và thư viện giao diện được nhúng trong binary; máy đích không cần Rust, Python
hay file giao diện đi kèm. Module và dữ liệu người dùng được lưu riêng.

## Chạy nhanh

Tải binary đúng hệ điều hành và kiến trúc từ
[GitHub Releases](https://github.com/assnssters/fmngweb/releases/latest) hoặc
artifact của [workflow build](.github/workflows/build.yml). Trên Linux:

```sh
chmod +x ./winmng
./winmng --setpass 'mat-khau-it-nhat-8-ky-tu'
./winmng
```

Windows, trong Command Prompt:

```bat
winmng.exe --setpass "mat-khau-it-nhat-8-ky-tu"
winmng.exe
```

Mở `http://localhost:8765` hoặc `http://IP-may:8765`. Mặc định manager bind
`0.0.0.0:8765`; dùng `--host 127.0.0.1` nếu chỉ truy cập từ máy hiện tại.
Xem các cờ bằng `winmng --help` (Linux: `./winmng --help`).

Thêm `-b` (hoặc `--background`) để chạy nền: lệnh trả về ngay, không in gì ra
terminal, và tiến trình vẫn chạy sau khi đóng terminal. Mọi thông báo đi vào
`<root>/winmng.log`. Các cờ khác (`--root`, `--host`, `--port`, `--server`, TLS…)
dùng như khi chạy trực tiếp:

```sh
./winmng -b --root /path/to/data --host 127.0.0.1 --port 8765
```

Khi chưa có mật khẩu, chạy tương tác sẽ hỏi tạo mật khẩu; chạy nền có form
thiết lập tại `/login` **chỉ nhận kết nối loopback trên máy cài đặt**. Manager
chỉ đăng ký relay sau khi thiết lập xong. Đặt mật khẩu trước khi đưa manager
ra reverse proxy/public; không dùng proxy công khai form thiết lập.
Có thể đọc mật khẩu từ dòng đầu của file bằng
`--reg-pass-once-file PATH`; lệnh này không tự xóa file. Các lệnh đặt mật khẩu
cập nhật hash rồi thoát; khởi động lại server để áp dụng mật khẩu mới.

Trang đăng nhập/thiết lập có nút sáng/tối và chọn ngôn ngữ ở góc dưới bên
phải. Lựa chọn được lưu trong trình duyệt và dùng chung với các trang quản
lý; màn hình thấp có thể cuộn xuống để dùng các nút mà không che form.

### Cài bằng installer

Chọn bộ cài x64/ARM64 trong cùng bản phát hành với binary. Linux dùng `.sh`
chứa sẵn binary musl tĩnh, ví dụ:

```sh
sh winmng-2.0.14-linux-x64.sh --check
sh winmng-2.0.14-linux-x64.sh --yes --prefix "$HOME/.local"
```

Tải trọn file trước khi chạy; installer kiểm tra Linux/kiến trúc, checksum
và khả năng chạy trước khi cài. Không cần libc riêng trên máy đích. Bỏ
`--prefix` để dùng `/usr/local` khi root, `~/.local` khi user thường; binary
ở `<prefix>/bin/winmng`. Dữ liệu `~/.winmng` được giữ khi cập nhật/gỡ.

Windows dùng `.msi`, yêu cầu admin, cho chọn thư mục cài; **Add to PATH** và
**Run automatically as a Windows service** bật sẵn khi cài mới. Khi bật tùy
chọn này, Windows tự chạy service `WinMNG` bằng LocalSystem khi khởi động máy,
kể cả trước khi đăng nhập. Mở CMD và chạy `sc.exe qc WinMNG`: dòng
`START_TYPE : 2 AUTO_START` xác nhận chế độ tự khởi động. Chạy `.exe` trực
tiếp hoặc thêm `-b` không tự đăng ký chạy cùng Windows.

Service mặc định dùng `%ProgramData%\WinMNG`; console dùng `%USERPROFILE%\.winmng`.
Đổi mật khẩu service trong Command Prompt admin rồi khởi động lại:

```bat
winmng.exe --root "%ProgramData%\WinMNG" --setpass "mat-khau-it-nhat-8-ky-tu"
sc.exe stop WinMNG
sc.exe start WinMNG
```

Mở terminal mới sau khi đổi PATH. Chi tiết build/gỡ và tùy chọn nằm trong
[Linux installer](installer/linux/README.md) và [Windows MSI](installer/windows/README.md).

### Cài đè bản Windows cũ

- **Đã cài bằng MSI:** không cần gỡ trước. Sao lưu thư mục dữ liệu, tải `.msi`
  mới cùng kiến trúc với bản đã cài, mở file và giữ nguyên thư mục, lựa chọn
  service/PATH và relay. Để trống **Password** và **Confirm Password** để giữ
  mật khẩu hiện tại, rồi bấm **Install**. Nếu chỉ chạy console, dừng console
  cũ trước khi cài. Service do MSI quản lý sẽ tự khởi động lại.
- **Chỉ tải `.exe` chạy trực tiếp:** dừng WinMNG, thay file cũ bằng `.exe` mới
  cùng kiến trúc, giữ tên và đường dẫn cũ. Chạy lại với cùng tài khoản và
  `--root` nếu trước đây đã dùng. Dữ liệu mặc định của console và service ở
  hai nơi khác nhau.

### Cập nhật MSI im lặng từ CMD/Shell Windows

Tải **cả file `.exe` mới và `.msi`** cùng kiến trúc với bản đang cài. Chạy lệnh
trong Command Prompt admin hoặc WinMNG Shell có quyền admin/LocalSystem. Ví dụ
với bản x64, sau khi lưu cả hai file vào `C:\Downloads`:

```bat
C:\Downloads\winmng-2.0.14-windows-x64-crt-static.exe --install-msi "C:\Downloads\winmng-2.0.14-windows-x64.msi"
```

Lệnh không mở giao diện cài đặt và không tự gọi UAC. Thêm
`--msi-log "C:\Logs\winmng-msi-copy.log"` để lấy **bản sao log sau khi
xong**: phải là file mới trong thư mục đã có, ngoài thư mục cài/dữ liệu; không
ghi đè file cũ. Log MSI gốc luôn ở thư mục staging riêng. Lệnh staging thường
mất vài giây rồi trả về khi service worker LocalSystem riêng đã sẵn sàng; MSI chạy
bất đồng bộ với `/qn /norestart`, tiếp tục dù Shell bị ngắt khi cập nhật service.
Lệnh in `Status: <đường dẫn status.json>` và `MSI log: <đường dẫn log>`.
**Chỉ `state=completed` mới xác nhận cài đặt và khởi động lại thành công**;
`failed` có lỗi trong status/log. Có thể đóng terminal sau khi lệnh trả về;
đợi `completed` trước khi tắt máy hoặc khởi động lại Windows. Không tự reboot;
mã MSI 3010/1641 được ghi thành công kèm `reboot_required=true`.

Giữ thư mục cài/dữ liệu, lựa chọn PATH/service của MSI từ v2.0.1 và toàn bộ
hash, ID, cấu hình/module/relay. Service dùng root đã đăng ký; `--root PATH`
khác root đó bị từ chối, không chuyển dữ liệu âm thầm. Root console và
`DATADIR` của MSI là hai lựa chọn riêng. Với console cũ chưa hỗ trợ bàn giao,
dừng console thủ công trước khi dùng binary mới; exe v2.0.1 không hiểu cờ mới.
Xem [mặc định, tương thích và theo dõi trạng thái](installer/windows/README.md#silent-background-msi-update).

[CI v2.0.13](https://github.com/assnssters/fmngweb/actions/runs/51365414676)
đã kiểm tra cài mới và nâng cấp **service từ MSI v2.0.1** trên Windows x64 và
ARM64. CMD thoát khi worker vẫn chạy. Ở lượt qua Shell, phiên ConPTY đã được
đóng trong lúc cập nhật. Cả hai lượt đều đạt `completed`, đăng nhập lại được,
giữ nguyên lựa chọn MSI và dữ liệu thử. Chưa kiểm tra toàn bộ quá trình tự khởi
động lại của bản chỉ chạy console trên Windows.

## Dữ liệu và cấu hình

Dữ liệu mặc định ở `~/.winmng` (Windows: `%USERPROFILE%\.winmng`).
`--root PATH` chỉ đổi thư mục dữ liệu, không đổi nguồn giao diện đã nhúng.
Luôn dùng cùng root cho lệnh đổi mật khẩu, reset ID và chạy server:

```sh
./winmng --root /path/to/data --setpass 'mat-khau-it-nhat-8-ky-tu'
./winmng --root /path/to/data --host 127.0.0.1 --port 8765
```

Giữ cả thư mục dữ liệu khi cập nhật binary hoặc chuyển máy, gồm `pass.hash`,
`winmng_client_id.txt`, `config.json`, `modules/` và trạng thái relay. Có thể
trỏ `--root` về dữ liệu project cũ; hash Werkzeug scrypt/PBKDF2-SHA256 được
hỗ trợ. `--reset-id` tạo ID ngẫu nhiên mới rồi thoát.

`config.json` được tạo mặc định khi thiếu, đọc lại khi khởi động và giới hạn
64 KiB. File đã có được giữ nguyên; trường chưa khai báo dùng mặc định.

| Cấu hình | Mặc định / cách dùng |
| --- | --- |
| `host`, `port` | `0.0.0.0`, `8765` cho manager |
| `relay_port` | `8766` khi chạy `--relay` |
| `server` | `null`; URL relay để manager kết nối ra |
| `terminal_home` | `null` tương đương `~`; thư mục PTY bắt đầu |
| `http` | `protocol: "http"`, `cert_path: null`, `key_path: null` |
| `remote_desktop` | `backend: "auto"`, `fps: 25`, `quality: 70`, `scale: 0.7`, `allow_input: false` |
| `relay.token` | `null`; token đăng ký relay tùy chọn |

Host/port ưu tiên **CLI → biến `HOST`/`PORT` → JSON**. `--server` ưu tiên
trường `server`. Chỉnh file rồi khởi động lại; Settings lưu HTTP/HTTPS,
bánh răng trong Remote lưu cấu hình Remote. Lỗi nặng được in ra terminal và
ghi vào `<root>/winmng.log`; log được làm rỗng khi khởi động và xóa khi thoát sạch.

Để bật HTTPS, chuẩn bị certificate và private key PEM khớp nhau:

```sh
./winmng --protocol https --tls-cert /path/to/fullchain.pem --tls-key /path/to/privkey.pem
```

Các cờ này ghi đè mục `http`; đường dẫn tương đối tính từ thư mục dữ liệu.
Settings kiểm tra certificate/key trước khi lưu. WebSocket dùng WSS khi
truy cập qua HTTPS.

## Relay

Cùng binary chạy được ở hai đầu; dùng thư mục dữ liệu riêng cho từng vai:

```sh
# Máy relay public, mặc định HTTP port 8766:
./winmng --root /path/to/relay-data --relay
# Máy được quản lý, đã đặt mật khẩu với cùng root này:
./winmng --root /path/to/client-data --outbound-only --server http://relay.example.com:8766
```

Mở trang `/` của relay, bấm **Connect** rồi đăng nhập bằng mật khẩu manager
của máy đó. URL máy có dạng `/winmng/<id>/web/`; HTTP và WebSocket được chuyển
tiếp, cookie đăng nhập tách theo từng máy. Máy được quản lý chỉ cần kết nối
ra ngoài; `--outbound-only` dùng endpoint loopback riêng. Bỏ cờ này nếu muốn
truy cập manager trực tiếp trong LAN đồng thời với relay.

Relay hỗ trợ HTTPS bằng các cờ TLS ở trên; `--server` phải dùng URL với đúng
giao thức và port. Nếu dùng token đăng ký, đặt cùng `relay.token` ở hai đầu
hoặc dùng `WINMNG_RELAY_TOKEN` khi JSON chưa đặt token. Token này độc lập với
mật khẩu manager. Với CA riêng, máy khách đặt
`WINMNG_RELAY_CA_CERT=/path/to/ca.pem`; trình duyệt cũng cần tin CA tương ứng.

Trạng thái relay ở `<root>/svtwinmng/svtwinmng_state.json`; đổi bằng
`--state-file PATH` hoặc `SVTWINMNG_STATE` (CLI ưu tiên). Giữ file này khi
chuyển relay. Không đưa token, mật khẩu hoặc dữ liệu riêng vào Git/artifact.

## Bảo mật đăng nhập — từ v2.0.12

- Manager và quản trị relay: **sai 5 lần → khóa 120 giây → tự mở và đặt lại**.
  Thời gian khóa tính từ lần sai thứ năm; gửi thêm trong lúc khóa không kéo dài
  thời hạn. Trả HTTP `429` kèm `Retry-After`, có đếm ngược Anh/Việt.
- Chỉ lần xác minh mật khẩu sai mới được tính; đăng nhập đúng xóa bộ đếm.
  Yêu cầu lỗi/bận không tính; bộ đếm chưa đủ năm lần hết hạn sau 120 giây
  không có lần sai mới. Trạng thái nằm trong RAM, khởi động lại sẽ xóa.
- Khóa theo **IP kết nối TCP**, không theo IP tự khai trong header. Người dùng
  chung NAT/proxy có thể chung bộ đếm; tất cả người qua cùng relay tới một
  manager dùng chung bucket của forwarder. Đây không phải giới hạn theo người dùng.
- Đăng xuất/hết hạn phiên sẽ ngắt WebSocket của phiên đó (terminal, desktop,
  metrics, QEMU); phiên PTY đang chạy không tự bị xóa.
- Dùng HTTPS/WSS hoặc mạng riêng, đặt token đăng ký relay, giới hạn truy cập
  bằng firewall/reverse proxy có xác thực và chỉ cho máy đáng tin tham gia.
  **Nội dung manager qua relay vẫn cùng origin với quản
  trị relay và các máy khác**; tách cookie theo đường dẫn không phải sandbox.
  Xem phát hiện và giới hạn còn lại trong [SECURITY.md](SECURITY.md).

## Các mục trên web

| Mục | Chức năng |
| --- | --- |
| Task Manager (`/`) | CPU, RAM, mạng và danh sách tiến trình có tìm kiếm/lọc/sắp xếp |
| File Manager (`/file_manager`) | Duyệt, sửa, upload/download, nén/giải nén; hỗ trợ Unicode và HTTP Range |
| Console (`/shell`) | Terminal PTY/ConPTY, tab độc lập, phím phụ và bàn phím mobile |
| Remote Desktop (`/monitor`) | Xem/điều khiển desktop đang có, clipboard và âm thanh khi nền tảng hỗ trợ |
| Module Store (`/module_store`) | Duyệt repository, chọn phiên bản, cài/gỡ module thành tab trên drawer; vẫn nhận JSON/ZIP |
| Settings (`/settings`) | Ngôn ngữ, sáng/tối, cỡ chữ terminal và cấu hình HTTP/HTTPS |

Ngôn ngữ, theme và cỡ chữ 8–32 px lưu riêng trong trình duyệt. File Manager
stream dữ liệu, phân trang danh sách và hiển thị lỗi trong dialog; FIFO,
socket và thiết bị đặc biệt bị từ chối. Trên Linux/Termux dùng đường dẫn
`/...` bản địa. Quyền thao tác phụ thuộc tài khoản chạy server.

Các tab có thể mở hộp chọn đường dẫn trên server bằng
`await window.WinMNGFiles.pick({mode: 'file', path: '/thu-muc'})`.
`mode` nhận `file`, `directory` hoặc `any` (mặc định); `path` là thư mục
ban đầu, bỏ trống để mở danh sách ổ/root của server. Hộp chọn có tạo file,
tạo thư mục, đổi tên và upload. Bấm file để đánh dấu; bấm thư mục để vào
trong rồi chọn thư mục hiện tại. Chỉ nút **Select** trả kết quả
`{path, name, isDirectory}`; đóng hoặc **Cancel** trả `null`. Đường dẫn
thuộc máy chạy server, giữ nguyên UTF-8 và cú pháp Linux/Windows. Trong
iframe module cùng origin, lời gọi tự mở hộp chọn ở trang cha.

**Terminal** bắt đầu ở `terminal_home`. Mọi người đã đăng nhập có thể cùng gõ
trong một tab và thấy cùng đầu ra. Mỗi gói được ghi liền mạch vào PTY. Các lần
gõ riêng lẻ của nhiều người vẫn có thể xen nhau trên cùng dòng lệnh. Hãy mở
tab riêng nếu cần chạy lệnh độc lập. Đã bỏ trần 8 kết nối mỗi tab. Để giới
hạn RAM, máy chủ cho phép tổng cộng 128 kết nối Shell và 32 phiên terminal.

CMD trên Windows nhận đường dẫn ổ đĩa bản địa (kể cả tên Unicode), không nhận
`terminal_home` UNC/device. Cấu hình UNC với CMD sẽ báo lỗi rõ ràng thay vì
âm thầm chuyển sang `C:\Windows`; có thể chọn shell hỗ trợ UNC qua `COMSPEC`.

Mở **Các tab** rồi chọn **Tham gia** để vào phiên vừa tạo ở máy khác hoặc
quay lại phiên đã rời. **Vừa với máy này** đặt kích thước terminal theo thiết
bị hiện tại. Máy giữ kích thước có thể **Kết thúc cho tất cả** sau khi xác
nhận. Khi có nhiều kết nối, chọn **Rời** để chỉ đóng tab ở máy mình. Khi máy
giữ kích thước rời đi, kết nối còn lại vào sớm nhất tự tiếp quản.

Khi nối lại cùng tab hoặc đọc chậm hơn máy khác, trình duyệt nhận tiếp phần
đầu ra còn thiếu. Máy chủ giữ tối đa 80.000 byte gần nhất cho mỗi phiên. Nếu
có đoạn đã hết hạn, tab sẽ báo và thoát chế độ bắt chuột trước khi hiển thị
phần còn lại. Khi phiên kết thúc, màn hình cuối vẫn mở để bạn đọc hoặc sao
chép. Mở **Chọn văn bản** để sao chép toàn bộ hoặc chỉ phần được đánh dấu.
Dòng dài tự ngắt theo chiều rộng terminal vẫn được sao chép thành một dòng.
Thanh phím mobile bám bàn phím ảo, hỗ trợ giữ Ctrl/Alt,
nhấn giữ phím điều hướng, IME tiếng Việt, emoji và paste.

Trong **Remote**, tắt **View only / Chỉ xem** ở bánh răng để điều khiển
(mặc định chỉ xem). Khi chỉ xem, con trỏ nhỏ có gạch chéo bên dưới, bàn phím,
chuột và gửi clipboard bị chặn; thu phóng vẫn hoạt động. Tuỳ chọn lưu qua
`remote_desktop.allow_input` hiện có (ngược với View only). Máy chủ cho phép
tối đa 4 luồng chụp đồng thời, tính cả chụp ảnh màn hình. Điện thoại dùng thao tác
bàn rê chuột: chạm để click, chạm hai ngón để nhấp phải, vuốt hai ngón lên/xuống
để cuộn, chụm/tách để zoom tối đa **600%**. Để kéo tab/cửa sổ, đưa con trỏ đến
vị trí cần kéo, chạm hai lần rồi giữ lần thứ hai và rê ngón tay; nhấc tay để thả.
Thao tác kéo không gửi click trước đó; chạm đơn chờ tối đa 420 ms để phân biệt
với kéo, còn hai chạm nhanh vẫn nhấp đúp.
PC hỗ trợ kéo thả, wheel và Ctrl+wheel để zoom. Keyboard mở/ẩn bàn phím;
thanh bên có phím tắt và Fit.

Chọn **Tiết kiệm**, **Cân bằng** hoặc **Mượt** để đặt nhanh tốc độ, tỷ lệ
và chất lượng. Có thể điều chỉnh từ 1 đến 120 FPS. Bật **Show FPS / Hiện FPS**
trong Settings để hiện bộ đếm nhỏ ở góc màn hình (mặc định ẩn, lưu riêng trên
trình duyệt). Bộ đếm chỉ tính khung đã vẽ, về 0 khi ảnh đứng yên hoặc ngừng vẽ;
không lấy số FPS cấu hình làm FPS thực.
Tốc độ thực tế phụ thuộc máy chủ, thiết bị xem và mạng. **Độ phân giải tối đa**
giữ tỷ lệ màn hình gốc và không phóng lớn ảnh nguồn. Chọn **Tự động** để dùng
thanh tỷ lệ. Nút ↻ tìm lại màn hình khi đổi thiết bị hiển thị.

Mặc định Remote truyền **JPEG**, nén bằng **libjpeg-turbo/TurboJPEG** liên kết
tĩnh với SIMD. Máy chủ tái sử dụng bộ nén và đọc trực tiếp vùng ảnh BGRA,
không truyền BGRA thô qua mạng. Máy chủ gửi
ảnh đầy đủ khi kết nối, khi đổi kích thước và định kỳ mỗi 10 giây. Giữa các
lần đó, máy chủ chỉ gửi vùng bao quanh phần màn hình thay đổi. Trình duyệt
yêu cầu tối đa hai khung đang truyền hoặc chờ vẽ; API cho client khác thương
lượng cửa sổ 1–8 khung. Khi nhận xác nhận, máy chủ chụp
ảnh mới từ desktop hiện tại.

Chọn **H.264**, encoder và preset trong phần cài đặt Remote. Trình duyệt dùng
WebCodecs khi chạy qua HTTPS hoặc localhost; nếu không hỗ trợ sẽ báo và dùng
JPEG mà không xoá lựa chọn đã lưu. Các lựa chọn codec/encoder/preset/Fast
được lưu trên trình duyệt và qua `/api/rdp/settings` vào `config.json`.
Lựa chọn hợp lệ đã lưu riêng ở trình duyệt được ưu tiên; trường chưa có dùng
giá trị máy chủ. Fast mode dùng preset nhanh nhất, chất lượng 30 và mục tiêu
120 FPS; không bảo đảm đạt 120 FPS. Kéo **Quality / Chất lượng** tự tắt Fast
để mức vừa chọn có hiệu lực, kể cả H.264; các giá trị thủ công không bị mất.

Client gửi `video_protocol: 1` có thể yêu cầu H.264 qua WebSocket `/ws/rdp`.
H.264 CPU tích hợp dùng `oxideav-h264` 0.2.1 **thuần Rust**, không gọi FFmpeg
hoặc wrapper encoder C/C++. `encoder: "auto"`, `"cpu"` và `"rust"` dùng encoder
này với phiên nén I/P liên tục, không B-frame/lookahead. Quality 10–100 điều
khiển QP 40–12; thay chất lượng tạo phiên mới bắt đầu bằng IDR, ngay cả khi
desktop đứng yên. Preset CPU được quy về `ultrafast`, `veryfast` hoặc `fast`
(effort 0–2) để giới hạn CPU; metadata báo preset thực tế. Đây không phải cam
kết nhanh hơn libx264 hoặc đạt FPS mục tiêu ở mọi độ phân giải.

Chỉ lựa chọn tường minh `"libx264"` hoặc GPU (`"gpu"`, `"h264_nvenc"`,
`"h264_qsv"`, `"h264_amf"`, `"h264_vaapi"`) cần FFmpeg tùy chọn.
`"gpu"` thử NVENC/QSV/AMF/VAAPI và không tự hạ xuống CPU. Mỗi khung là một
access unit Annex B đầy đủ sau header 16 byte `[0,0,width,height]`, có
`desktop_format` ngay trước và SPS/PPS lặp lại cùng IDR. Nếu encoder không
khởi động hoặc lỗi, máy chủ gửi `codec_fallback` rồi tiếp tục JPEG; không có
cấu hình hay client cũ nào bị đổi giao thức. Chỉ bật FFmpeg tùy chọn bằng
`WINMNG_FFMPEG=1` (có thể đặt `WINMNG_FFMPEG_PATH`); `WINMNG_H264_GPU_ENCODER`
chọn encoder GPU khi muốn giới hạn thử nghiệm.

Khi cuộn nhanh hoặc xem nội dung chuyển động, JPEG có thể dùng nhiều băng
thông. Nếu mạng chậm, chọn **Tiết kiệm**, giảm chất lượng hoặc giới hạn
độ phân giải ở 1280×720.

Trên Linux, Remote tự dò socket X11 ở `/tmp/.X11-unix`, socket Wayland
trong `XDG_RUNTIME_DIR` và `/run/user/<uid>`, cùng thiết bị `/dev/dri/cardN`.
Không cần đặt `DISPLAY`/`WAYLAND_DISPLAY` để thấy desktop cục bộ. Các biến
môi trường hiện có được ưu tiên; X11 vẫn cần quyền Xauthority phù hợp.
Mỗi nguồn được thử chụp với thời hạn 700 ms, tối đa bốn phép thử song song
và khoảng 1,6 giây cho một lượt dò. Chỉ nguồn chụp thành công mới hiện trong
danh sách, kèm tên backend/display. Kết quả lưu 10 giây; nút ↻ yêu cầu dò lại.
Video, điều khiển và clipboard dùng cùng nguồn đã chọn.

X11 chụp trực tiếp; XFIXES cho phép vẽ con trỏ, XTEST dùng để điều khiển.
Wayland phụ thuộc compositor hỗ trợ `grim`; nhập phím cần `wtype`, clipboard
cần `wl-copy`/`wl-paste`. Compositor thiếu giao thức chụp tương thích sẽ không
xuất hiện trong danh sách.

Chỉ chế độ chụp GPU/DRM tuỳ chọn trên Linux cần `WINMNG_FFMPEG=1`, FFmpeg
có `kmsgrab`, driver và quyền truy cập thiết bị. Chụp X11 và Windows dùng
trực tiếp API hệ thống.

Trên Windows, `--admin` yêu cầu UAC. Manager đã elevated tự thử LocalSystem,
giữ thư mục dữ liệu và fallback Administrator khi thất bại; tài khoản thường
giữ quyền hiện tại. MSI có tùy chọn cài service. Điều khiển session khác
(active/connected/disconnected/idle có user) cần LocalSystem/service: manager
tạo agent riêng trong session đích bằng token user hoặc token SYSTEM được chuyển
session, không chụp thay từ session của manager. Mỗi agent dùng cổng loopback
do manager cấp, không chiếm cố định một cổng. Android/Termux có thể hạn chế
`/proc` và các thao tác hệ thống; bản Linux musl không thay bản Android.

**Module:** manifest tự định nghĩa HTML/file phụ, input/toggle, nút hành
động, args và tải binary theo `$os`, `$arch`, `$exe`; không có module mẫu hay
nút start/stop chung. **Install package** nhận `.json` hoặc `.zip` tối đa
128 MiB; ZIP chứa `manifest.json` ở gốc hoặc trong một thư mục bao ngoài.
Nếu khai báo `entry`, file đó phải tồn tại trong gói.
Trường trong `ui.fields` có `type: "file"`, `"directory"` hoặc `"folder"`
hiển thị ô đường dẫn kèm nút **Browse** gọi hộp chọn File Manager;
`folder` tương đương `directory`. Giá trị đã chọn lưu như chuỗi qua cơ chế
lưu cấu hình hiện có; hủy không đổi giá trị. HTML GUI cũng có thể gọi
`WinMNGFiles.pick()` trực tiếp rồi gán `result.path` vào input của mình.

**Update ZIP** yêu cầu cùng ID và module đã dừng. Cập nhật giữ
`module_config.json`, dữ liệu đã có trong `data/` và file cũ không có trong
gói mới; nên lưu dữ liệu lâu dài trong `data/`. Gói lỗi hoặc module có
symlink/file đặc biệt bị từ chối cập nhật.

**Module Store:** dán URL repository vào ô tìm kiếm rồi tải danh mục.
Repository có thể là HTTP(S) static site, Cloudflare Worker, file JSON trực
tiếp hoặc URL GitHub được hỗ trợ. Danh mục và package được tải bởi server,
không cần CORS ở repository. Danh sách nguồn lưu riêng trong trình duyệt.
Nếu thiếu `index.json`, Store thử `manifest.json`, rồi `modules/index.json`;
manifest JSON tải kèm file entry/GUI và các đường dẫn tương đối trong `files`.
Repo này có danh mục tại `modules/index.json` cho QEMU, không kèm module demo.
Chọn phiên bản trước khi cài/cập nhật; server kiểm tra ID, phiên bản gói và
phiên bản hiện đang cài để từ chối thao tác cũ/xung đột. Cập nhật giữ dữ liệu
như Update ZIP. Sau khi cài, module xuất hiện thành tab cố định trong drawer;
tab mở thẳng giao diện riêng ở toàn chiều rộng, tên module hiện trên navbar
và tiêu đề trang. Cấu hình, tệp, đầu ra và cập nhật nằm ở các mục phụ; module
không có HTML mở form/hành động của manifest. **Module Store** luôn là một
tab riêng trong menu; module không có nút quay về Store hay tay nắm sắp xếp.
Nếu file GUI bị thiếu, trang mở Cấu hình và báo cách cập nhật gói đầy đủ;
cấu hình đã lưu vẫn chỉnh được. QEMU 1.0.1 có đủ ô cấu hình CPU, RAM, đĩa
và thiết bị; bản cũ cần cập nhật gói để lấy GUI/cấu hình đầy đủ và sửa paste
qua relay. Cập nhật manager và relay để nhận đường kết nối màn hình mới.
Nhóm mặc định luôn giữ Terminal, Remote, Task Manager và các mục tích hợp.
Có thể kéo cạnh drawer hoặc dùng phím mũi tên trên tay nắm để đổi chiều rộng.
`/app_modules` và các API cũ tiếp tục hoạt động. Xem [modules/README.md](modules/README.md)
về định dạng repository và module QEMU cài riêng.

## Client native

Giao diện web dùng trên điện thoại và máy tính được nhúng sẵn trong WinMNG.
Mở địa chỉ manager bằng trình duyệt để dùng Remote. Bản v2.0.13 không kèm
ứng dụng native riêng hay APK Android. Mã nguồn `client/` của ứng dụng đó
đã được bỏ từ trước nên workflow `native-client.yml` không build được.

## Build từ source

Build cần Rust stable **1.95 trở lên**, C compiler, CMake và Make hoặc
Ninja. JPEG dùng crate `turbojpeg` với `default-features = false` và hai
feature `cmake`, `require-simd`: Cargo biên dịch libjpeg-turbo từ source đi
kèm `turbojpeg-sys`, liên kết tĩnh và dùng binding có sẵn. Không cần cài
libjpeg-turbo riêng hoặc mang DLL/thư viện JPEG theo binary. Thiếu hỗ trợ
SIMD sẽ làm build thất bại để tránh phát hành encoder chậm.

Trên x64 cần thêm NASM 2.13 trở lên để build SIMD; ARM64 dùng NEON qua C
compiler và không cần NASM. Ví dụ Linux Debian/Ubuntu:

```sh
sudo apt-get install build-essential cmake nasm
./build.sh
# Build static musl trên máy Linux x64:
sudo apt-get install musl-tools
rustup target add x86_64-unknown-linux-musl
CC_x86_64_unknown_linux_musl=musl-gcc \
CXX_x86_64_unknown_linux_musl=musl-gcc \
CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc \
  ./build.sh x86_64-unknown-linux-musl
```

Trên Linux ARM64, dùng compiler musl bản địa và target
`aarch64-unknown-linux-musl`; hậu tố biến tương ứng là
`aarch64_unknown_linux_musl` / `AARCH64_UNKNOWN_LINUX_MUSL`.
Termux cần `rust`, `clang`, `cmake`, `make`; thêm `nasm` nếu build x64.

Windows cài Rust bằng rustup. Với lần cài mới, có thể chọn GNU từ đầu
bằng `rustup-init.exe -y --default-host x86_64-pc-windows-gnu --default-toolchain stable --profile minimal`.
Mở Command Prompt mới rồi chạy:

```bat
build.bat
```

`build.bat` mặc định x64 GNU, tự chuẩn bị Rust GNU, LLVM-MinGW và công cụ
build CMake/Ninja/NASM portable đã ghim SHA-256; lần đầu cần Internet. Cache ở
`%LOCALAPPDATA%\WinMNG\toolchains`, không cần Visual Studio/admin và không đổi
PATH hệ thống. Có sẵn MSVC/SDK thì có thể chọn
`build.bat x86_64-pc-windows-msvc`; MSVC bật `+crt-static`. Windows ARM64
cần Clang/clang-cl để biên dịch NEON của libjpeg-turbo. Trong Developer
Command Prompt có SDK/compiler ARM64, CMake, Ninja và Clang trên PATH:

```bat
set CMAKE_GENERATOR=Ninja
set CC_aarch64_pc_windows_msvc=clang-cl
set CXX_aarch64_pc_windows_msvc=clang-cl
build.bat aarch64-pc-windows-msvc
```

Hai script build release với `--locked`, chép binary ra gốc project, giữ
cache và không tự chạy server. Linux mặc định target native của `rustc`;
`CARGO_TARGET_DIR` đổi chỗ cache. Build trực tiếp bằng
`cargo build --release --locked` cho binary trong `target/release/`.
Release dùng ThinLTO và strip symbols theo `Cargo.toml`.

CI tạo bốn artifact, mỗi artifact chỉ chứa binary:

| Hệ điều hành | x64 | ARM64 |
| --- | --- | --- |
| Linux (musl) | `x86_64-unknown-linux-musl` | `aarch64-unknown-linux-musl` |
| Windows (MSVC, CRT tĩnh) | `x86_64-pc-windows-msvc` | `aarch64-pc-windows-msvc` |

Workflow binary và installer đều build libjpeg-turbo static với SIMD trên
bốn target; Linux dùng musl compiler bản địa, Windows dùng MSVC/SDK và
Ninja, ARM64 chọn `clang-cl`. NASM chỉ được chuẩn bị cho x64. Cache Cargo
tách theo target, bao gồm output CMake. Các job kiểm tra binary Linux không
có ELF interpreter/shared dependency và Windows không nhập CRT/JPEG DLL;
checks Rust/Node chạy riêng.
Cross-build thành công không có nghĩa đã kiểm chứng runtime trên máy đích.

## Bảo trì và kiểm tra

Các mục tích hợp ở `src/features/`; `build.rs` tự đăng ký mục có `mod.rs`.
Khung chung ở `src/ui/`; tài nguyên đi qua `src/assets.rs`. Giữ file client
nguồn và build lại sau khi sửa HTML/CSS. Hướng dẫn agent ở [AGENTS.md](AGENTS.md),
nhật ký thay đổi ở [UPDATE.md](UPDATE.md).

Các lệnh kiểm tra JavaScript/trình duyệt bên dưới dùng Node.js 22 trở lên.

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
node --test tests/*.test.cjs
cargo build --locked
node tests/standalone_smoke.cjs ./target/debug/winmng
# Cần Chromium; đặt CHROMIUM nếu tên executable khác mặc định:
node tests/browser_smoke.cjs ./target/debug/winmng
node tests/remote_browser_smoke.cjs ./target/debug/winmng
# Browser + capture thật, idle/reconnect 2 giây: Linux, Chromium, Xvfb, xsetroot:
node tests/remote_connection_browser_smoke.cjs ./target/debug/winmng
NATIVE_REMOTE_RELAY=1 node tests/remote_connection_browser_smoke.cjs ./target/debug/winmng
# Thử JPEG trên Linux với Xvfb, ss, trình biên dịch C và header Xlib, libjpeg
node tests/native_remote_smoke.cjs ./target/debug/winmng
NATIVE_REMOTE_RELAY=1 node tests/native_remote_smoke.cjs ./target/debug/winmng
NATIVE_REMOTE_RESIZE=1 node tests/native_remote_smoke.cjs ./target/debug/winmng
# H.264 Rust thực; FFmpeg chỉ làm oracle giải mã của test, không bật trên server:
NATIVE_REMOTE_H264=1 node tests/native_remote_smoke.cjs ./target/debug/winmng
NATIVE_REMOTE_H264=1 node tests/remote_connection_browser_smoke.cjs ./target/debug/winmng
NATIVE_REMOTE_H264=1 NATIVE_REMOTE_RELAY=1 node tests/remote_connection_browser_smoke.cjs ./target/debug/winmng
# Kiểm tra riêng đường FFmpeg/libx264 tùy chọn:
NATIVE_REMOTE_H264=ffmpeg node tests/native_remote_smoke.cjs ./target/debug/winmng
# FPS/Quality với Chromium giải mã thật; peer HTTP/WebSocket giả, không test backend:
node tests/remote_fps_overlay_browser_smoke.cjs
SHELL_FLOW_RELAY=1 node tests/shell_backpressure_smoke.cjs ./target/debug/winmng
# Chạy trên Windows thật, không dùng cross-check thay runtime:
node tests/shell_windows_smoke.cjs ./target/debug/winmng.exe
# Login/setup: trang và asset nhúng qua fixture file, 72 bố cục và nút thật:
node tests/public_ui_browser_smoke.cjs ./target/debug/winmng
# Bố cục mobile trên Chromium, dùng trang/asset nhúng và fixture file:
node tests/mobile_layout_browser_smoke.cjs ./target/debug/winmng
# HTTPS cần openssl; các smoke dùng dữ liệu tạm:
node tests/https_smoke.cjs ./target/debug/winmng
node tests/relay_smoke.cjs ./target/debug/winmng
```

Khi thử thủ công, dùng home hoặc `--root` tạm. Chép binary cần giữ ra ngoài
`target/` trước khi `cargo clean`; giữ nguyên thư mục dữ liệu người dùng.

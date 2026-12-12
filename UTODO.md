
- tạo lại README.md gọn vừa
- thêm installer cho linux và  windows, linux là .sh  ( dạng self-extracting archive ( nén nguyên file winmng vào .sh) cài qua shell, gọn và có màu, dễ nhìn, có check arch,mỗi file sh là một arch riêng, tương thích, libc nếu k thì khỏi cài ), windows là msi ( windows api, giao diện cài gọn, cài cần admin, chọn path cài, thêm vào $PATH của windows ( bật sẳn )  và cài dạng service ( bật sẳn ))
installẻ là build ở cái riêng tab action 
- sửa cho encode của remote desktop thêm, hỗ trợ cpu, gpu, cpu chạy đc cả encode cao như h264 av1 ... luôn, chỉnh preset đc tất
- sửa nút allow remote trong setting  thành nút view only bật tát, nếu   bật view only thì  con trỏ trong   đó thành con trỏ kiểu nhỏ hơn và có gạch chéo ở dưới cursor nhỏ nhỏ
- thêm  cho phép file manager  call , lấy path file kiểu có  tab nào cần chọn file , thư mục, call về  file manager,  hiện ra dialog chọn file, trong đó chỉ có vài nút cơ bản : tạo  file, thư mục,  rename, upload, khi ấn vào file, ở dưới nó sẽ lên: select : name file  sau đó ấn nút select để xong chọn path
 nếu folder thì vào folder đó, select , sau đó âns nút select như file
- fix lag remote desktop
- xóa app module, thêm store module, cho phép tải module  dạng tab vào winmng, có nút tải và uninstall, làm phân drawer đủ rộng để chứa tab, chia thành 2 phần là tab mặc định ( ko thể xóa ) như terminal, remote, taskmgr và dưới là  phần động á xóa đc . cho phép thêm / fetch url  đa dạng , cho phép cho url repo thẳng vào thanh search của  phần store 
store chia như flak hub, microsoft store á tải xong  xuất hiện tại thanh drawer kia, code thanh drawer cho phép  kéo đc
repo  cho phép là cloudflared worker, static page,..., bạn cos gì test bằng python -m http.server giúp
cho phép  chia theo phiên bản, chống xung đột bản cũ / mới 
bạn
làm thử trc qemu , full  tự detect qemu, có nút baaytj tắt:
audio, network ,ram ổ, usb, kernel, qemu x64, aarch, powerpc, machine  lệnh cpu sse ,... , virtio, vga gpu virgl
chọn cpu ( full  cpu gì cx đc, host lên đầu file và default ), ảo hóa như hyper haxm kvm hvf set cache,...
cho phép chạy, view qua spice on web hay vnc trên web ( tự detext port mở ko đc và mở port khác khả dụng) , hỗ trợ  di  chuột như remote desktop, bàn phím và thanh bên giống nhưng loại bỏ đa số tính năng, không input tiếng việt, ghi há  làm gì ra has lamf gif là được ! cho phép hiển wua khung nhỏ hoặc nút ấn để focus, to đó lên để remote thẳng


- xóa phần thừa / file thừa , fix nhìn trên mobile , thanh top bar với trren cùng không đụng nhau, nó có cái gì đó ngăn cách 1 khoản nhỏ
- thêm sửa theme sáng tối ở trang login, sửa ngôn ngữ và theme sáng tối nằm dưới cùng gốc phải thay vì trên
- thêm nhật kí, log, xem tại phần setting có nút , ấn vào ra dialog nhật kí, chia theo ngày qua giao diện, chọn ngày xem
- làm hoàn thiên phần relay, relay có giao diện , search theo ip/ tên  máy (hostname), id máy
id máy lấy từ trong máy ra, mỗi máy có ip khác nhau, ko phụ thuộc vào ip, tạo mới, kiểu 1 máy có duy nhất 1 id tạo ra , không phải ngẫu nhiên nếu tạo lại id lần nữa thì là chính id đó
test relay, đảm bảo remote desktop, file, terminal và các phần khác đều hoạt động bình thuongf
máy xóa ssu 180 ngày không online, 
mỗi 17s gửi tín hiệu tới  relay 1 lần,  gửi hostname, ip ,id, cpu core ram , cpu model , hđh , winmng ver qua
ấn vào nút  truy cập bằng tiếng anh thì nó vô trang login của wwinmng máy đó và vào điều khiển bth, nhớ test local
- fix lôi quyền lúc đặt mật khẩu trên thiết bị thiếu quyền nhiw android, termux, sau khi ấn pass và confirm thì nó báo lỗi permission error ( termux ko truy cập đc file cấp cao như /tmp ...)
- fix kiểu tạo 1 display x11 mới mà vô remote desktop không hiển thị ( tạo mới, sau khi đã start winmng ), làm tự  check wayland /x11 / gpu có thể view và trên đó lúc ấn vào tab đó đi

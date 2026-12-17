# WinMNG native

Client Rust cho Android arm64, Windows x64 và Linux x64, dùng egui/eframe
và wgpu với cửa sổ native; không dùng WebView. Workspace và `Cargo.lock`
trong thư mục này độc lập với server ở thư mục gốc.

Kết nối bằng IP, `IP:port` hoặc URL; cổng manager mặc định là `8765`.
Mặc định thử HTTPS trước và chấp nhận chứng chỉ tự ký. Dùng `--verify-cert`
để xác thực chứng chỉ TLS; nhập URL `http://...` khi cần HTTP.

```sh
winmng-native --connect 192.168.1.10
winmng-native --connect https://manager.example:8765 --verify-cert
winmng-native --connect http://192.168.1.10:8765 --render cpu
```

Client dùng API/cookie đăng nhập và WebSocket của WinMNG hiện có: `/login`,
`/api/resource_manager`, `/api/processes`, `/api/files/*`, `/api/shell/*`,
`/ws/shell`, `/api/monitor/list`, `/api/rdp/*`, `/ws/rdp`, `/ws/rdp/input`,
`/api/modules/*` và API cấu hình. Khi qua relay, dùng URL client dạng
`https://relay.example/winmng/CLIENT_ID/web`; HTTP và WebSocket phải giữ
đúng prefix tương ứng của relay. Không cần đổi route server.

`--render auto|cpu|gpu` chọn adapter vẽ wgpu. CPU cần driver đồ họa phần mềm
(Linux dùng Mesa lavapipe); GPU cần driver Vulkan/GLES/Direct3D tương thích.
Lựa chọn này độc lập với `--decoder auto|cpu|gpu` của Remote. JPEG của server
hiện tại vẫn được hỗ trợ; H.264 chỉ dùng khi nguồn gửi công bố đúng codec.
Khả năng giải mã H.264 bằng phần cứng phụ thuộc backend và thiết bị thực tế;
chọn GPU vẽ giao diện không đồng nghĩa với giải mã video bằng GPU.

Chạy các lệnh build sau từ thư mục gốc repository. Cần Rust stable hiện hành,
C/C++ compiler, CMake và NASM cho các dependency native. Linux còn cần
`pkg-config`, thư viện phát triển X11, Wayland, xkbcommon, EGL và Vulkan;
Ubuntu/Debian có thể cài:

```sh
sudo apt-get install build-essential pkg-config cmake nasm \
  libx11-dev libxrandr-dev libxi-dev libxcursor-dev libxinerama-dev \
  libxkbcommon-dev libwayland-dev libegl1-mesa-dev libvulkan-dev \
  libgl1-mesa-dri mesa-vulkan-drivers
bash scripts/build-native-client.sh desktop
```

Bản Linux dùng GNU libc và thư viện đồ họa hệ thống; binary mặc định nằm ở
`client/target/x86_64-unknown-linux-gnu/release/winmng-native` trên máy x64.
Windows cần Visual Studio Build Tools với Desktop development with C++ và
Windows SDK:

```powershell
rustup target add x86_64-pc-windows-msvc
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
./scripts/build-native-client.ps1 -Platform desktop -Target x86_64-pc-windows-msvc
```

Binary Windows nằm ở
`client/target/x86_64-pc-windows-msvc/release/winmng-native.exe`.

Android dùng `NativeActivity` và lib `winmng_native`, API tối thiểu 26,
target SDK 35, quyền `INTERNET` và cho phép HTTP. Manifest được sinh từ
`[package.metadata.android]` trong `Cargo.toml`; không dùng manifest XML rời.
Cài JDK 17, Android command-line tools, rồi chuẩn bị SDK/NDK:

```sh
sdkmanager 'platform-tools' 'platforms;android-35' 'build-tools;35.0.0' 'ndk;27.2.12479018'
rustup target add aarch64-linux-android
cargo install cargo-apk --version 0.10.0 --locked
export ANDROID_HOME=/opt/android-sdk
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/27.2.12479018"
bash scripts/build-native-client.sh android
```

Đổi đường dẫn SDK theo máy. Trên Windows đặt các biến tương ứng bằng
`$env:ANDROID_HOME`/`$env:ANDROID_NDK_HOME` rồi chạy
`./scripts/build-native-client.ps1 -Platform android`. Script đóng gói bằng
`cargo apk build --package winmng-native --lib --target aarch64-linux-android`,
kiểm chữ ký bằng `apksigner` và giữ nguyên `client/Cargo.lock`. `cargo-apk`
0.10.0 chưa nhận cờ build `--locked`, nên script chạy `cargo fetch --locked`
trước, đóng gói offline và kiểm lockfile sau đó.

APK debug đã ký nằm ở `client/target/debug/apk/winmng-native.apk`.
Mặc định build cục bộ dùng debug keystore Android của lập trình viên;
có thể ghi đè bằng `CARGO_APK_DEV_KEYSTORE` và
`CARGO_APK_DEV_KEYSTORE_PASSWORD`. CI tạo key debug tạm cho mỗi lượt, vì thế
APK từ hai lượt CI có thể có chữ ký khác nhau và không cập nhật trực tiếp
cho nhau. Đây là APK thử nghiệm, chưa phải bản phát hành ký bằng key riêng.

Kiểm tra workspace và chạy UI thật trên máy có màn hình:

```sh
cargo fmt --manifest-path client/Cargo.toml --all -- --check
cargo clippy --manifest-path client/Cargo.toml --workspace --all-targets --locked -- -D warnings
cargo test --manifest-path client/Cargo.toml --workspace --locked
client/target/x86_64-unknown-linux-gnu/release/winmng-native --render cpu --smoke-ui /tmp/opencode/native-ui.json
```

`--smoke-ui` vẽ một số frame rồi thoát, lưu JSON adapter/số frame và ảnh PNG.
`--smoke-api --connect URL --password-file PATH` kiểm API đã đăng nhập và PTY;
chỉ chạy với server/thư mục dữ liệu thử. Workflow `native-client.yml` build
ba artifact client riêng, chạy UI Linux bằng Xvfb + Mesa CPU Vulkan và lưu
bằng chứng UI riêng. Build APK và kiểm chữ ký không thay cho kiểm thử runtime
trên điện thoại Android; build Windows cũng không xác nhận GPU trên máy đích.

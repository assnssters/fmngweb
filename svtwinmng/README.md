# svtwinmng — Rust relay

Relay đã được chuyển vào `src/relay.rs`, dùng chung binary `winmng`.

```sh
cargo build --release --locked
./target/release/winmng --relay --host 0.0.0.0 --port 8080
```

Client:

```sh
./target/release/winmng --port 8081 --server https://relay.example.com
```

Danh sách client: `/`. Giao diện máy: `/winmng/<id>/web/`.
Đăng nhập dùng mật khẩu của manager tại máy tương ứng.

Giữ `svtwinmng_state.json` để bảo toàn danh sách và ID cũ. Đổi đường dẫn bằng
`--state-file PATH` hoặc `SVTWINMNG_STATE=PATH`; `HOST`/`PORT` vẫn được hỗ trợ.
Xem [README chính](../README.md) để biết cách build, giới hạn và nền tảng.

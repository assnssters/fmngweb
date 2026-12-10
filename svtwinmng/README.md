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

When the relay is reachable from the public internet, protect agent
registration with a shared secret. Set `WINMNG_RELAY_TOKEN` to the same
random value in the relay and each managed agent's environment before
starting them. The value is sent only in the outbound WebSocket hello and is
compared in constant time; it is never written to relay state or logs.

```sh
WINMNG_RELAY_TOKEN='<random-secret>' ./target/release/winmng --relay
WINMNG_RELAY_TOKEN='<random-secret>' ./target/release/winmng --server https://relay.example.com
```

If the variable is unset, the legacy protocol remains available for existing
deployments. Use a long, unique secret whenever the relay is exposed outside
the private network.

Danh sách client: `/`. Giao diện máy: `/winmng/<id>/web/`.
Đăng nhập dùng mật khẩu của manager tại máy tương ứng.

Giữ `svtwinmng_state.json` để bảo toàn danh sách và ID cũ. Đổi đường dẫn bằng
`--state-file PATH` hoặc `SVTWINMNG_STATE=PATH`; `HOST`/`PORT` vẫn được hỗ trợ.
Xem [README chính](../README.md) để biết cách build, giới hạn và nền tảng.

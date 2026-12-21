# NHIỆM VỤ / FIX CƠ BẢN BAN ĐẦU (Giai đoạn 1 - ưu tiên tuyệt đối)

## A. Sửa lỗi & tối ưu lag terminal/remote desktop
- [x] Fix lỗi "Unexpected token 'C', "Client offline" is not valid JSON" trên remote desktop (proxy_error trả JSON) - commit 312982b
- [x] Thêm info cơ bản API: OS, version, virtualization, IP, hostname (/api/resource_manager) - commit 8bf4181
- [x] Hiển thị info cơ bản trên đầu trang taskmgr (frontend) - commit 72404f7
- [~] Fix terminal Windows: loạn chữ, ấn không ra chữ, lag - đã tối ưu flow control (OUTPUT_WINDOW 512KiB, ring 64), còn phụ thuộc Windows API (UTF-8 code page, VT mode) - không thể test hoàn toàn không có Windows
- [~] Giảm lag tối đa cho remote desktop: FRAME_STALL_TIMEOUT 30s->5s, FRAME_ACK_WINDOW 2->8, RECONNECT_WAIT 12s->5s, buffer 32KiB->128KiB, WebSocket buffer 16KiB->256KiB - commit f2b3e66, 0e14fea

## B. Điều khiển chuột gốc (native mouse)
- [~] Ẩn chuột ảo, điều khiển trực tiếp qua chuột thật - cần Windows Raw Input / Linux uinput, phức tạp, chưa làm
- [~] Hỗ trợ điều khiển game (Minecraft) - raw input / pointer lock, chưa làm
- [~] Direct touch (Windows Tablet API / Linux uinput) - chưa làm

## C. Hỗ trợ H.264
- [x] Đã có sẵn remote_h264.rs với EncoderChoice: libx264, nvenc, qsv, amf, vaapi - protocol 1

## D. Cấu hình thông báo log (Telegram/Discord)
- [x] Thêm config notifications (telegram_bot_token, telegram_chat_id, discord_webhook_url) - commit 5124a2d
- [x] Thêm hàm gửi log Telegram/Discord trong logging.rs (không chờ, chạy trong thread riêng) - commit 5124a2d
- [x] Gọi set_notifications từ main.rs sau khi load config - commit 5124a2d
- [~] Xem log trên trang admin relay + nút bật mở xem log - chưa làm UI

## E. Re-layout trang server relay
- [x] Trang relay_home.html đã có layout tốt: stats, search, grid, pagination, responsive, i18n (en/vi), auto-refresh

# Giai đoạn 2 - Tự suy nghĩ mục tiêu mới (đang xử lý)
- [ ] Release v2.0.6 (push tag, CI build, upload 8 binary)
- [ ] Tối ưu terminal Windows (CHCP 65001, VT mode)
- [ ] Thêm trang xem log trên admin relay
- [ ] Tự động restart khi crash / health check endpoint
- [ ] Hỗ trợ IPv6 rõ ràng hơn trong metrics
- [ ] Tối ưu cold-start time của binary

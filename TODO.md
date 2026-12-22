# WinMNG 项目进度

## ✅ 已完成

### 系统架构
- Rust 后端完全重写，替代 Python
- 纯 Rust 架构，无外部多媒体依赖（无 FFmpeg）
- 原生 Rust 图像编码（原始 BGRA 帧）

### 终端（Shell）
- WebSocket 终端连接
- 输出流量控制（512 KiB 窗口）
- 64 条广播环
- 输入确认机制
- 共享控制与所有权转移
- 重连与输出重播
- Unicode/越南语支持

### 远程桌面（Remote Desktop）
- 原始 BGRA 帧编解码器（无 FFmpeg 依赖）
- WebSocket 隧道输入（鼠标、键盘）
- 画质/帧率/缩放控制
- 编解码器选择（原生/JPEG）
- 快速模式（高 FPS，低质量，超快预设）

### 远程代理（Relay）
- WebSocket 隧道代理
- 访问令牌保护
- 客户端管理（在线/离线状态）
- 管理页面（机器列表、设置、日志）

### 安全
- 跨来源请求保护（same-origin）
- 密码哈希存储（scrypt）
- 会话令牌认证
- 间隔限制

### 安装程序
- Linux 安装脚本（x64/arm64）
- Windows MSI 安装程序（x64/arm64）
- 静态二进制发布

## 🔄 进行中
- 发布 v2.0.7（含编解码器选择和快速模式）

## ⏳ 待办
- 原生鼠标控制（Windows Raw Input）
- 远程桌面 HTTP 回退输入
- Telegram/Discord 日志通知
- 管理页面日志查看器（已完成）

## 已知问题
- remote_discovery 测试在无头 Linux 上失败（预期，与更改无关）
- 远程桌面 GPU 捕获需要 ffmpeg（已禁用，改用原生编码）
- 远程桌面 HTTP 代理代码尚未完全重构为原生编码

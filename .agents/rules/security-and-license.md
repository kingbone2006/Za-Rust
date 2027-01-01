---
description: Security, at-rest encryption, release integrity, GPL-3.0-only licensing, trademark, and anti-abuse rules.
---

# Security, Licensing & Community Rules

## 1. At-Rest Data Security
- Never write plaintext cookies, session tokens, or encryption keys to disk or logs.
- Use cross-platform **Envelope Encryption**: a single 32-byte master key in the OS Keyring (Secret Service / Windows Credential Manager / Apple Keychain) → HKDF-SHA256 → AES-256-GCM for session secrets + SQLCipher AES-256 for local message storage.
- Keep hidden-conversation PIN verification off the UI thread (Argon2id) and fail closed on invalid/missing state.

## 2. Release integrity
- Embed release notes locally. Do not introduce automatic checks, downloads or installation of application updates.
- Fetch packaged tools over HTTPS and verify the pinned SHA-256 digest before adding them to a Windows ZIP. Publish corresponding source and checksums alongside the application.
- If the signed updater is reintroduced later, retain HTTPS host restrictions, SHA-256, Ed25519 signature verification and safe atomic replacement for user-writable installs.

## 3. Licensing, Trademark & Anti-Abuse
- All workspace crates are licensed under **`GPL-3.0-only`** (`LICENSE`). Preserve GPL-3.0 headers/metadata across all crates.
- Respect `TRADEMARK.md`: "Zalux" and official icons are protected project marks; public forks with behavioral modifications must rebrand.
- **Tôn trọng quyền riêng tư & Giới hạn nền tảng:** Không triển khai hoặc tiếp nhận tính năng vượt thiết lập riêng tư của người dùng khác (tìm kiếm/khai thác tài khoản đã ẩn thông tin, gửi tin nhắn/lời mời kết bạn với người đã chặn tin nhắn hoặc chặn kết bạn, trích xuất dữ liệu không được cấp quyền) hay vượt qua cơ chế bảo vệ và rate-limit từ nền tảng.
- **Anti-Abuse:** Reject features or patches intended for bulk messaging, spam automation, or multi-account farming.
- **Independent disclaimer:** Always preserve clear disclosure that Za-Rust is an independent community project not affiliated with VNG / Zalo.

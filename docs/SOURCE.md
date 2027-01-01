# Nguồn gốc Za-Rust

Za-Rust là bản sửa đổi độc lập dựa trên [Zalux](https://github.com/todo-laterx/zalux-r) theo GPL-3.0-only. Giữ nguyên [giấy phép](../LICENSE), thông tin tác giả và [chính sách nhãn hiệu](../TRADEMARK.md) của dự án gốc. Za-Rust không thuộc VNG hay Zalo.

## Mốc so sánh

- Ngày tích hợp 01/01/2027.
- Tag gốc `v1.6.1` tại `ba26f205bd2e418729338ab555f6b24e35356041`.
- 307 tệp trong bản lưu mã nguồn 1.6.1 đã được đối chiếu theo đường dẫn và nội dung với Git. Cây nguồn gồm ứng dụng GPUI và các crate `zalo-core`, `zalo-app`, `zalo-media`.
- Bản Windows cũ dùng để so sánh có SHA-256 của chương trình bên trong là `407a4c3ff05f3a84b84d9a521d58927b280d8869804127ac78b49345217eaa7c`. Bộ phân tích và các gói thực thi cũ được tách khỏi mã nguồn phát hành.

## Phạm vi phục dựng

Từ bảng vị trí dòng Rust trong chương trình Windows, 7.991 cặp dòng và cột phân biệt theo tệp cho biết 127 đường dẫn có thể đối chiếu. Tìm thấy 115 đường dẫn trong lịch sử Git có sẵn. 12 đường dẫn sau chưa có bản tương ứng trong 371 commit đã khảo sát có thay đổi ở `src` hoặc `crates`.

| Nhóm | Tệp chỉ thấy trong chương trình cũ |
| --- | --- |
| Sao lưu | `crates/zalo-app/src/backup.rs`, `crates/zalo-core/src/sync/backup.rs` |
| Tài liệu và ghi chú | `src/system/mydocs.rs`, `src/system/notes.rs`, `src/ui/mydocs_modal.rs` |
| Nhạc chuông | `src/system/ringtone.rs`, `src/ui/settings/ringtone_studio.rs` |
| Không gian làm việc và giao diện | `src/system/workspace_extra.rs`, `src/ui/command_palette.rs`, `src/ui/wallpaper/autumn.rs` |
| Giao diện riêng của bản cũ | Hai tệp Rust cho trang thiết lập trong `src/ui/settings/` và các hộp thoại trong `src/ui/` |

Một đường dẫn trùng nhau chỉ cho biết các phiên bản có chung cấu trúc. Tên tệp, dòng và cột còn lại trong chương trình đã tối ưu không đủ để xác định nội dung hàm, mức tương đương tính năng hay phiên bản chính xác của bản cũ. Khi nâng cấp, so sánh từ commit gốc bằng `git diff ba26f205bd2e418729338ab555f6b24e35356041...HEAD` và kiểm tra riêng các sửa đổi của Za-Rust.

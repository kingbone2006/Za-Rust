# Bảo mật và quyền riêng tư của Za-Rust

## Dữ liệu trên máy

- Trên Windows, hồ sơ mặc định nằm trong `%APPDATA%\io.github.kingbone2006.ZaRust`. Mỗi hồ sơ phụ có thư mục và mục lưu khoá riêng. Đăng nhập, tin nhắn và tuỳ chọn từ các ứng dụng khác không tự chuyển sang.
- [Mã quản lý phiên](crates/zalo-app/src/session.rs) và [kho khoá](crates/zalo-app/src/vault.rs) sử dụng kho thông tin xác thực của hệ điều hành để bảo vệ khoá chủ. Bí mật đăng nhập dùng AES-256-GCM và cơ sở dữ liệu tin nhắn sử dụng SQLCipher. Nếu không mở được kho khoá, mặc định ứng dụng giữ phiên trong bộ nhớ. Tránh bật `allow_unencrypted_storage` hoặc đặt `ZALUX_ALLOW_UNENCRYPTED_STORAGE=1` vì chúng cho phép ghi dữ liệu không mã hoá.
- Phạm vi mã hoá trên không bao gồm mọi tệp. Hãy bảo vệ ảnh đã tải, thư mục cache, nhật ký và ảnh chụp màn hình. Không gửi nguyên thư mục hồ sơ cho người khác.
- Tin đã thu hồi có thể còn nội dung hoặc thông tin tệp trong bản lưu trên thiết bị. Za-Rust hiển thị phần còn lưu kèm nhãn **Đã thu hồi**. Khi bạn mở ảnh, video hay sticker, ứng dụng có thể yêu cầu tài nguyên theo liên kết còn hiệu lực. Hãy tôn trọng quyền riêng tư của người gửi.

## Nhật ký và kiểm thử

Lỗi đăng nhập QR chỉ giữ mã lỗi số từ phản hồi máy chủ. Phần chẩn đoán sự kiện trò chuyện ghi số lượng tin và mã lệnh. Các thay đổi này không xoá nhật ký mà phiên bản cũ đã tạo. Trước khi chia sẻ, vẫn cần kiểm tra và che tên, nội dung tin nhắn, đường dẫn trên máy, định danh và liên kết riêng tư.

Để kiểm tra giao diện mà không đăng nhập, dùng [kiểm tra ngoại tuyến](docs/TESTING.md#kiểm-tra-ngoại-tuyến). Các lệnh `--api-check`, `--api-watch` và các bài thử kết nối thật được đánh dấu `#[ignore]` có thể sử dụng tài khoản đang đăng nhập. Chỉ chạy chúng với tài khoản thử và không công khai đầu ra.

## Kết nối và quyền hệ thống

| Chức năng | Dữ liệu và kết nối cần lưu ý |
| --- | --- |
| Đăng nhập, tin nhắn và cuộc gọi | Ứng dụng liên lạc với dịch vụ và máy chủ nội dung của Zalo. Cuộc gọi, quay hoặc chụp màn hình cần các quyền hệ thống tương ứng. |
| [Bản đồ trong hội thoại](src/ui/bubbles.rs) | Nếu thiếu ảnh xem trước, ứng dụng có thể yêu cầu ô bản đồ từ OpenStreetMap. Máy chủ có thể biết vùng bản đồ và địa chỉ IP. Mở bản đồ ngoài sẽ chuyển sang trình duyệt. |
| [Nhận dạng chữ](src/system/ocr.rs) và [tách nền](src/system/webcam_bg.rs) | Một số chức năng tải mô hình từ Hugging Face khi cần, kiểm tra SHA-256 và xử lý trên thiết bị. |
| [Phím tắt](src/system/hotkey_probe.rs) | Windows dùng `RegisterHotKey` rồi `UnregisterHotKey` để thử xem tổ hợp phím đã bị chiếm hay chưa. |
| Phiên bản | Ghi chú đi kèm chương trình. Không tự thăm dò, tải hoặc cài bản cập nhật từ GitHub. Các liên kết kho mã nguồn, báo lỗi và bản phát hành mở khi người dùng bấm. |

Đây là mô tả các luồng đã rà soát trong mã nguồn. Không coi tài liệu này là chứng nhận an toàn của tệp thực thi, thư viện bên thứ ba hoặc những phiên bản khác. Xem [hướng dẫn đối chiếu gói](docs/PACKAGING.md#kiểm-tra-gói-tải-về) trước khi chạy.

## Báo cáo riêng tư

Khi phát hiện vấn đề có thể lộ phiên, thông tin cá nhân hoặc nội dung tin nhắn, hãy sử dụng [Security của Za-Rust](https://github.com/kingbone2006/Za-Rust/security) nếu tính năng báo cáo riêng đã bật. Nếu chưa có kênh riêng, hãy yêu cầu người duy trì mở kênh mà không công khai chi tiết nhạy cảm. Ghi rõ phiên bản, hệ điều hành, tình huống tái hiện bằng dữ liệu giả và mức ảnh hưởng. Không đính kèm token, cookie, mã QR đăng nhập hay dữ liệu thật của người khác.

<p align="center"><img src="assets/Za-Rust.png" width="108" height="108" alt="Biểu tượng ZR của Za-Rust"></p>

# Za-Rust

Ứng dụng nhắn tin Zalo trên máy tính, viết bằng Rust và GPUI. Za-Rust là bản phát triển độc lập từ [Zalux 1.6.1](https://github.com/todo-laterx/zalux-r/tree/v1.6.1), không thuộc VNG và không được Zalo bảo trợ.

[Phiên bản thử nghiệm](https://github.com/kingbone2006/Za-Rust/releases) · [Thay đổi](CHANGELOG.md) · [Báo lỗi](https://github.com/kingbone2006/Za-Rust/issues) · [Quyền riêng tư](SECURITY.md)

## Dùng thử trên Windows x64

Bản `1.6.2-rc.2` dành cho kiểm thử. Gói chạy trực tiếp là `Za-Rust-1.6.2-rc.2-windows-x64.zip`. Bản này chưa có chữ ký số Authenticode.

1. Chọn một bản **Pre-release** trên trang phát hành. Tải gói có đuôi `-windows-x64.zip` kèm `SHA256SUMS.txt`. Gói `-source.zip` chứa mã nguồn để tự biên dịch.
2. [Đối chiếu SHA-256](docs/PACKAGING.md#kiểm-tra-gói-tải-về), giải nén cả thư mục rồi chạy `Za-Rust.exe`. Giữ nguyên thư mục `bin` để phát video. Bản thử nghiệm chưa có bộ cài.
3. Đăng nhập trong hồ sơ mới. Ứng dụng lưu dữ liệu tại `%APPDATA%\io.github.kingbone2006.ZaRust`. Nó không tự chuyển phiên đăng nhập hoặc lịch sử từ bản cũ. Xoá thư mục vừa giải nén vẫn giữ lại dữ liệu hồ sơ.

Bạn có thể [kiểm tra giao diện ngoại tuyến](docs/TESTING.md#kiểm-tra-ngoại-tuyến) trước khi đăng nhập. Ứng dụng không tự kiểm tra hay tải phiên bản từ GitHub. Mở **Thiết lập → Hệ thống → Xem thay đổi** để đọc ghi chú đi kèm, kể cả khi mất mạng.

## Các thay đổi chính

| Khi sử dụng | Hành vi |
| --- | --- |
| Ảnh, album và video | Vòng xoay báo đang tải. Có thể thử lại khi mất kết nối. Nếu tệp hết hạn, khung ảnh hiện gợi ý nhờ người gửi gửi lại. |
| Tin nhắn đã thu hồi | Nhãn đỏ **Đã thu hồi** kèm nội dung thiết bị còn lưu. Tin đã ẩn vẫn được che. Ứng dụng không thể khôi phục dữ liệu chưa nhận hoặc tệp đã bị máy chủ xoá. |
| Chú thích ảnh | Bỏ đường dẫn nội bộ dạng `content://media/external/images/media/6018`, giữ phần chữ người gửi viết. |
| Thanh tác vụ và khay hệ thống | Huy hiệu đỏ trên biểu tượng ZR và bong bóng xanh trong khay hiện số tin chưa đọc đến `99+`. Di chuột lên khay để xem tổng chính xác của các hồ sơ đang mở. |

<img src="docs/windows-badges.png" width="608" alt="Minh hoạ khay hệ thống và thanh tác vụ khi có 0, 1, 8, 10, 25, 99 hoặc trên 99 tin chưa đọc">

Khi đọc hết tin, biểu tượng ZR trở lại trong khay. Vị trí và kích thước huy hiệu trên thanh tác vụ phụ thuộc vào phiên bản Windows và cài đặt hiển thị.

## Biên dịch từ mã nguồn

Trên Windows, dùng Rust stable cho `x86_64-pc-windows-msvc`, Visual Studio 2022 Build Tools với **Desktop development with C++** và Windows SDK, CMake, NASM và Strawberry Perl. Chạy trong Developer PowerShell x64. Đảm bảo Perl của Strawberry được tìm thấy trước Perl của Git. Cần kết nối mạng cho lần tải thư viện đầu tiên.

```powershell
git clone https://github.com/kingbone2006/Za-Rust.git
Set-Location Za-Rust
cargo fetch --locked --target x86_64-pc-windows-msvc
cargo build --locked --release --bin za-rust
```

Nếu đã giải nén gói mã nguồn, mở PowerShell trong thư mục chứa `Cargo.toml` và chạy hai lệnh Cargo. Chương trình nằm tại `target\release\za-rust.exe`. Khi tự biên dịch, đặt `ffmpeg.exe` và `ffprobe.exe` trong `target\release\bin` hoặc trong `PATH`.

## Kiểm thử và đóng góp

```powershell
cargo check --locked
cargo test --locked --workspace
cargo clippy --locked --bin za-rust -- -D clippy::correctness -D clippy::let_underscore_future
python -m unittest discover -s scripts -p 'test_*.py'
```

Các bài kiểm thử đóng gói dùng Python 3.11 trở lên. Xem [hướng dẫn đóng góp](CONTRIBUTING.md), [quy trình phát hành](docs/PACKAGING.md) và [các trường hợp cần kiểm thử trên Windows](docs/TESTING.md). Không đính kèm dữ liệu tài khoản, mã QR đăng nhập, token hay nhật ký chưa che thông tin cá nhân vào báo lỗi.

## Nguồn gốc và giấy phép

Mã nguồn theo [GPL-3.0-only](LICENSE). Cảm ơn nhóm Zalux và các tác giả đã đóng góp cho dự án gốc. [Hồ sơ nguồn](docs/SOURCE.md) ghi lại phiên bản nền, phạm vi đối chiếu với bản Windows cũ và những phần chưa xác định được. Xem thêm [chính sách nhãn hiệu của dự án gốc](TRADEMARK.md).

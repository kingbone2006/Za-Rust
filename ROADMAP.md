# Phạm vi phát triển của Za-Rust

## Bản thử nghiệm Windows

Ưu tiên kiểm tra [các thay đổi](CHANGELOG.md) trên Windows x64 bằng [bảng kiểm thử](docs/TESTING.md). Ghi nhận kết quả thực tế của giao diện, ảnh và video, thông báo, dữ liệu hồ sơ và mức sử dụng tài nguyên trên các máy có cấu hình khác nhau.

## Sau khi kiểm thử

- Xử lý lỗi xác nhận được từ bản thử nghiệm và thêm bài kiểm thử hồi quy.
- Đánh giá những phần chưa đối chiếu được giữa bản Windows trước đây và [mã nguồn 1.6.1](docs/SOURCE.md). Tách riêng từng yêu cầu tính năng có tình huống sử dụng cụ thể.
- Đưa bộ cài Windows vào một đợt phát hành sau khi bản chạy trực tiếp đã được chấp nhận.

Mỗi thay đổi nên có nhánh và commit riêng. Giữ quy ước [giao diện](docs/DESIGN_PHILOSOPHY.md), [đóng góp](CONTRIBUTING.md) và [quyền riêng tư](SECURITY.md). Lộ trình của [dự án gốc](https://github.com/todo-laterx/zalux-r/blob/v1.6.1/ROADMAP.md) được lưu tại mốc nguồn tương ứng.

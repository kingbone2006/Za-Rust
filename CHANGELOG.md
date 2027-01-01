# Za-Rust v1.6.2-rc.2

Bản thử nghiệm cho Windows x64. Giải nén trọn gói `-windows-x64.zip` để chạy. Gói `-source.zip` dành cho người muốn tự biên dịch.

## Điểm mới trong RC2

- **Bảo mật** được cải thiện nhờ cập nhật thư viện kết nối, đọc ảnh và giải nén ZIP. Bản này dùng SQLCipher 4.21 và SQLite 3.54.1.
- **Nhật ký đăng nhập** chỉ ghi mã trạng thái thay cho nội dung phản hồi và URL chuyển hướng. Nhật ký trò chuyện đã bỏ phần xem trước tin nhắn và đường dẫn video.
- **Kiểm thử ngoại tuyến** hoạt động trước khi đăng nhập. Chạy `--self-test --headless` để ứng dụng dựng khung ảnh, video và nhãn thu hồi rồi tự thoát mà không mở hồ sơ hay tạo mã QR.
- Trên **Linux**, thao tác dán không còn chờ tiến trình phụ sau khi hết thời gian đọc clipboard. Kết nối với kho khoá Secret Service được mã hoá.

## Trò chuyện

- **Ảnh và video** hiển thị vòng xoay trong lúc tải. Khi không thể tải do mất mạng, bạn có thể thử lại ngay trong khung.
- **Tệp hết hạn** có thông báo ngay tại vị trí ảnh hoặc video và gợi ý nhờ người gửi gửi lại.
- **Tin nhắn đã thu hồi** có nhãn đỏ. Nội dung còn lưu và chưa bị ẩn xuất hiện cùng nhãn. Ứng dụng không khôi phục được dữ liệu chưa nhận.
- **Chú thích** ẩn đường dẫn nội bộ của Android và giữ lại lời nhắn đi kèm.
- **Khi đổi tài khoản**, tác vụ tải ảnh cũ không còn ghi kết quả vào bộ nhớ đệm của phiên mới.

## Windows

- **Tin chưa đọc** hiện trong bong bóng xanh ở khay hệ thống và huy hiệu đỏ trên biểu tượng ZR ở thanh tác vụ. Khi vượt 99 tin, di chuột lên khay để xem tổng chính xác.
- **Hồ sơ riêng** cho Za-Rust. Lần đầu mở ứng dụng, bạn cần đăng nhập lại.
- **Ghi chú phiên bản** đọc được ngoại tuyến. Ứng dụng không tự kiểm tra, tải hoặc cài bản cập nhật từ GitHub.

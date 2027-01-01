# Kiểm thử Za-Rust trên Windows x64

## Kiểm tra ngoại tuyến

Trong thư mục đã giải nén, chạy đoạn PowerShell sau để kiểm tra biểu tượng, tài nguyên SVG và các khung tải, hết hạn, thử lại cùng nhãn thu hồi ở giao diện sáng và tối.

```powershell
$test = Start-Process -FilePath '.\Za-Rust.exe' -ArgumentList '--self-test', '--headless' -WindowStyle Hidden -PassThru -Wait
if ($test.ExitCode -ne 0) { throw "Kiểm tra GPUI thất bại, mã $($test.ExitCode)" }
```

Lệnh này dựng một khung hình trong cửa sổ ẩn rồi tự thoát, không đọc hồ sơ hay tạo mã QR. Máy vẫn cần môi trường đồ hoạ. Cửa sổ ẩn không chạy hoạt ảnh, vì vậy cần quan sát chuyển động trong cửa sổ đang hoạt động.

## Kiểm tra tương tác

Dùng tài khoản và nội dung thử nghiệm của bạn. Chỉ chụp ảnh minh hoạ sau khi che tên, số điện thoại, nội dung riêng tư và mã QR đăng nhập. Bảng dưới đây là tiêu chí chấp nhận cho bản thử nghiệm.

| Trường hợp | Kết quả mong đợi |
| --- | --- |
| Chạy từ thư mục giải nén mới, đường dẫn có dấu và khoảng trắng | Mở đúng Za-Rust. Có thể đăng nhập mới, không cần di chuyển phiên cũ. |
| Thanh tiêu đề, Alt+Tab, thanh tác vụ, khay, thông báo, Thiết lập → Hệ thống | Hiện tên Za-Rust và biểu tượng ZR tại những vị trí Windows cho phép. Kiểm tra tỷ lệ hiển thị 100%, 125% và 150%. |
| Tài khoản có 0, 1, 10 và 100 tin chưa đọc | [Đối chiếu hình minh hoạ](windows-badges.png). Khi Windows bật huy hiệu, số hiện lần lượt là 1, 10 và 99+. Di chuột lên khay thấy đủ 100. Đọc hết tin thì quay về biểu tượng ZR. |
| Mở ảnh toàn màn hình, thu ứng dụng xuống khay rồi mở lại | Huy hiệu gắn với cửa sổ trò chuyện, giữ đúng số sau khi mở lại ngay cả khi không có tin mới. |
| Hai hồ sơ cùng chạy, thay đổi tỷ lệ màn hình và ngôn ngữ | Khay hiển thị tổng của các hồ sơ đang chạy. Nội dung khi rê chuột đổi ngôn ngữ. Biểu tượng không bị cắt ở tỷ lệ 125% và 150%. |
| Ảnh đơn, album, lưới ảnh và trình xem ở mạng chậm | Có chỉ báo tải ngay trong khung, tự biến mất khi ảnh sẵn sàng. Không nhảy bố cục. Khi bật giảm chuyển động thì chỉ báo đứng yên. |
| Video thiếu ảnh đại diện | Nút phát vẫn dùng được. Trong trình xem có chỉ báo khi tải hoặc đợi dữ liệu. |
| Mất kết nối, máy chủ bận rồi kết nối lại | Bấm thử lại được. Lỗi tạm thời không bị gắn nhãn hết hạn. |
| Ảnh thu nhỏ hết hạn, ảnh gốc còn | Tự thử nguồn ảnh gốc. Không kết luận mất ảnh chỉ dựa vào ảnh thu nhỏ. |
| Ảnh và video thực sự hết hạn | Hiện thông báo ngay trong khung cùng gợi ý nhờ gửi lại. Ô nhỏ có thể dùng biểu tượng hoặc thông báo rút gọn. |
| Chú thích chỉ chứa URI Android hoặc xen với lời nhắn | Ẩn đường dẫn nội bộ. Bảo toàn chữ, dấu tiếng Việt, các liên kết thông thường và ngắt dòng có ý nghĩa. |
| Thu hồi tin nhắn đã nhận, ảnh, video, GIF, sticker | Phần có sẵn hiển thị cùng nhãn đỏ **Đã thu hồi**. Không cần bấm nút xem gốc. Không hiện chuỗi JSON thô nếu không còn dữ liệu. |
| Tin đã ẩn, chuyển tài khoản khi ảnh đang tải | Không lộ nội dung bị che hoặc đưa kết quả về nhầm tài khoản. |
| Mở Thiết lập → Hệ thống khi mất mạng | Đọc được ghi chú phiên bản. Không xuất hiện công tắc hoặc yêu cầu kiểm tra cập nhật. |

Thử lại với giao diện sáng và tối. Khi báo lỗi, ghi phiên bản, tỷ lệ màn hình, thao tác, kết quả quan sát và kết quả mong đợi. Ghi riêng những mục chưa thử.

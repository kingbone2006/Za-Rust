# Đóng gói Za-Rust

## Kiểm tra gói tải về

Tải ZIP và `SHA256SUMS.txt` từ cùng một [bản phát hành](https://github.com/kingbone2006/Za-Rust/releases). Trong PowerShell, chạy lệnh sau tại thư mục tải về. Thay tên tệp bằng phiên bản thực tế.

```powershell
$file = Get-Item -LiteralPath '.\Za-Rust-1.6.2-rc.2-windows-x64.zip'
$hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
if ((Get-Content -LiteralPath '.\SHA256SUMS.txt') -cnotcontains "$hash  $($file.Name)") {
    throw 'Mã SHA-256 không khớp hoặc thiếu tên tệp. Dừng giải nén.'
}
```

SHA-256 giúp đối chiếu nội dung với danh sách công bố. Bản thử nghiệm chưa có chữ ký Authenticode. Chỉ tải từ kho dự án mà bạn tin cậy.

## Tạo gói mã nguồn

Dùng Python 3.11 trở lên và Git trong một bản clone sạch. Kiểm tra đã commit đầy đủ mã nguồn trước khi đóng gói. Lệnh dưới đây tạo ZIP từ commit hiện tại, kiểm tra danh sách tệp, rồi ghi kết quả vào `dist`.

```powershell
python -m unittest discover -s scripts -p 'test_*.py'
python scripts/package_release.py
```

Gói chỉ chứa các tệp Git quản lý. Công cụ từ chối nhiều loại tệp nhạy cảm, tệp thực thi, dữ liệu phục dựng và thư mục build. Vẫn phải kiểm tra nội dung thay đổi trước khi commit.

## Gói chạy trực tiếp trên Windows x64

Biên dịch theo [README](../README.md#biên-dịch-từ-mã-nguồn). Tải đúng bản FFmpeg đã cố định trong [script đóng gói](../scripts/package_release.py). Ví dụ dưới đây dùng PowerShell.

```powershell
$url = python -c "from scripts.package_release import FFMPEG_URL; print(FFMPEG_URL)"
$archive = Join-Path $env:TEMP 'ffmpeg-za-rust.zip'
Invoke-WebRequest -Uri $url -OutFile $archive
python scripts/package_release.py --ffmpeg $archive
```

Script kiểm tra kiến trúc PE x64, bảy cỡ biểu tượng ZR trong tài nguyên Windows và mã SHA-256 của gói FFmpeg trước khi lấy `ffmpeg.exe`, `ffprobe.exe` cùng giấy phép. Gói ZIP có thư mục `ui/assets` chứa emoji, tài liệu về nguồn gốc, thông báo giấy phép và `Za-Rust.exe`. Bản tự build nên chạy kiểm thử với cả thư mục đã giải nén để phát hiện tài nguyên bị thiếu.

## Nhánh và bản phát hành thử

- Tạo nhánh `feature/...` hoặc `fix/...` cho từng thay đổi. Gộp các commit đã rà soát vào `main`.
- Tạo nhánh `release/<phiên bản>`, đồng bộ `Cargo.toml`, `Cargo.lock` và cập nhật `CHANGELOG.md`. Nội dung changelog được biên dịch vào cửa sổ Hệ thống.
- Chạy kiểm thử, tạo tag có chú thích theo mẫu `v1.6.2-rc.2` trên commit phát hành và chỉ đẩy tag cần phát hành. Không dùng `git push --tags` vì bản clone có thể chứa tag của dự án gốc.
- [Workflow phát hành](../.github/workflows/release.yml) kiểm tra phiên bản, biên dịch và kiểm thử trên Windows. Tag dạng `v*-rc.*` tại kho Za-Rust sẽ tạo GitHub Pre-release cùng ZIP mã nguồn, ZIP Windows và `SHA256SUMS.txt` khi các bước đều đạt.
- Chạy thủ công bằng **Run workflow** chỉ tạo gói trong Actions để kiểm tra. Quy trình hiện không tạo bộ cài, không đánh dấu bản thử nghiệm là Latest và không xuất dữ liệu cho trình tự cập nhật.

## Nền tảng khác

[CI](../.github/workflows/ci.yml) còn kiểm tra Linux và macOS. Trên Linux, cài thư viện hệ thống theo bước `Install Linux build deps` rồi chạy `cargo build --release --locked --bin za-rust`. Trên macOS cần Xcode Command Line Tools và CMake. Dùng FFmpeg hệ thống khi thử các tính năng video. Quy trình phát hành thử hiện chỉ phân phối tệp chạy cho Windows x64.

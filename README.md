<div align="center">

<img src="images/icon.png" width="128" alt="Biểu tượng Mirra">

# Mirra

**Xem và điều khiển iPhone ngay trên máy tính Windows, không cần cáp.**

Hình và tiếng đi qua AirPlay. Chuột và bàn phím đi qua Bluetooth.<br>
Không bẻ khóa, không cài app lên iPhone, miễn phí.

[Tính năng](#tính-năng) · [Cách dùng](#cách-dùng) · [Phím tắt](#phím-tắt) · [Tự build](#tự-build) · [Gặp lỗi](#gặp-lỗi) · [English](#english)

</div>

---

| Bắt đầu | Chờ iPhone | Đã kết nối | Cài đặt |
| :---: | :---: | :---: | :---: |
| <img src="images/start.png" width="200" alt="Màn hình bắt đầu"> | <img src="images/waiting.png" width="200" alt="Đang chờ iPhone"> | <img src="images/connected.png" width="200" alt="iPhone đã kết nối"> | <img src="images/settings.png" width="200" alt="Trang cài đặt"> |

## Tính năng

**Hình và tiếng**
- Hiện màn hình iPhone trong một cửa sổ hình iPhone, kéo to nhỏ tự do và giữ đúng tỉ lệ.
- Phát tiếng iPhone ra loa máy tính, chỉnh âm lượng và chọn loa ngay trong app.
- Chữ vẫn dễ đọc khi thu nhỏ cửa sổ.

**Điều khiển**
- Chạm, kéo, cuộn, chụm hai ngón bằng chuột.
- Nút Home, đa nhiệm, khóa máy, âm lượng.
- Gõ thẳng từ bàn phím máy tính, có tiếng Việt (Telex hoặc VNI).
- Dán chữ từ máy tính sang iPhone bằng `Ctrl+V`.

**Kết nối**
- Một nút **Kết nối**, app chỉ từng bước còn lại.
- Mã PIN 4 số cho lần đầu, để người khác cùng mạng không chiếu nhầm vào máy bạn.
- iPhone đã ghép Bluetooth tự nối lại; mất hình thì app báo và chờ iPhone chọn lại.
- Tìm được máy tính cả ở một số mạng Wi-Fi chặn dò tìm thiết bị, nhờ báo địa chỉ qua Bluetooth.
- Giữ iPhone không tự khóa khi đang chiếu, dừng sau 30 phút không dùng.

**Giao diện**
- Tiếng Việt và tiếng Anh, nền tối hoặc sáng.
- Giao diện kính trong mờ cho cả app lẫn khung iPhone, bật tắt trong Cài đặt.

## Yêu cầu

| | Cần có |
| --- | --- |
| Máy tính | Windows 11 bản 64-bit, có Wi-Fi và Bluetooth. Giao diện kính cần Windows 11 22H2 trở lên |
| iPhone | Đã thử trên iPhone 14 Pro Max, iOS 26.2. Máy và phiên bản khác chưa thử |
| Mạng | iPhone và máy tính kết nối được với nhau trong cùng một mạng Wi-Fi |

Không cần tài khoản, không cần gói giải mã trả phí của Windows, không cần Chế độ nhà phát triển trên iPhone.

## Cách dùng

Lần đầu:

1. Cho iPhone và máy tính vào **cùng một mạng Wi-Fi**, bật **Bluetooth** trên cả hai.
2. Trên iPhone: **Cài đặt > Trợ năng > Thu phóng**, bật lên. Không cần phóng to. iPhone cần mục này để nhận chạm từ máy tính.
3. Mở `mirra.exe`, bấm **Kết nối**. Nếu Windows hỏi về tường lửa, chọn **Allow** cho loại mạng bạn đang dùng.
4. Trên iPhone: **Cài đặt > Bluetooth**, chọn tên máy tính.
5. Trên iPhone: vuốt từ góc trên bên phải xuống, bấm **Phản chiếu màn hình**, chọn **Mirra**, rồi nhập mã 4 số hiện trên máy tính.

Những lần sau chỉ cần bấm **Kết nối** trên máy tính và chọn **Mirra** trong Phản chiếu màn hình trên iPhone.

**Gõ tiếng Việt:** trên iPhone, thêm bàn phím **Tiếng Việt Telex** cho bàn phím cứng và để Mirra ở kiểu Telex (mặc định). Bấm `Ctrl+Space` để đổi bàn phím của iPhone khi cần gõ tiếng Anh.

## Phím tắt

Dùng khi cửa sổ iPhone đang được chọn.

| Thao tác | Phím hoặc chuột |
| --- | --- |
| Chạm, kéo | Chuột trái |
| Cuộn | Con lăn |
| Phóng to, thu nhỏ nội dung | `Ctrl` + con lăn |
| Màn hình chính | `Esc`, nút giữa chuột hoặc `Ctrl+Shift+H` |
| Đa nhiệm | `Ctrl+Shift+A` |
| Khóa máy | `Ctrl+Shift+L` |
| Tăng, giảm âm lượng | `Ctrl+Shift+↑`, `Ctrl+Shift+↓` |
| Đổi bàn phím iPhone | `Ctrl+Space` |
| Dán chữ từ máy tính | `Ctrl+V` |
| Chọn hết, hoàn tác, làm lại | `Ctrl+A`, `Ctrl+Z`, `Ctrl+Y` |
| Đổi cỡ cửa sổ | `Ctrl` `+`, `Ctrl` `-`, hoặc kéo mép cửa sổ |
| Di chuyển cửa sổ | Kéo viền iPhone, hoặc `Alt` + kéo |
| Xoay 90° | `Ctrl+Shift+R` |
| Ghim cửa sổ lên trên cùng | `Ctrl+Shift+T` |
| Chụp màn hình | `Ctrl+Shift+S` (lưu vào `Pictures\Mirra`) |
| Hiện thông số hình | `Ctrl+Shift+F` |
| Đóng cửa sổ iPhone | `Ctrl+Q` |

## Giới hạn hiện tại

- **iPhone phải mở khóa.** iPhone khóa thì AirPlay ngừng gửi hình.
- **Phải tự chọn Phản chiếu màn hình trên iPhone** mỗi lần kết nối. iOS không cho máy tính bật thay.
- **Chưa chép được chữ từ iPhone về máy tính** khi dùng Bluetooth.
- **Nội dung có bản quyền** (phim trong một số app) có thể hiện màn hình đen.
- **Telex đổi cả chữ tiếng Anh**, ví dụ "test" thành "tét"; hãy đổi bàn phím bằng `Ctrl+Space`.
- Khi iPhone đang phóng to bằng Thu phóng, điểm chạm bị lệch.
- Màn hình ngang, dán đoạn dài và chữ có biểu tượng cảm xúc chưa được thử kỹ.
- Chưa hiện thông báo iPhone trên Windows.

## Gặp lỗi

| Hiện tượng | Cách xử lý |
| --- | --- |
| iPhone không thấy **Mirra** | Kiểm tra hai máy cùng Wi-Fi. Ghép Bluetooth trước rồi mở lại Phản chiếu màn hình. Cho `mirra.exe` qua tường lửa Windows |
| Có hình nhưng không điều khiển được | Kiểm tra iPhone đã nối Bluetooth với máy tính và **Thu phóng** đã bật |
| Chữ ra kiểu "ve62 chu7a" | Trong Cài đặt của Mirra chọn **Telex**, trên iPhone chọn bàn phím **Tiếng Việt Telex** |
| Chạm lệch chỗ | Đưa iPhone về cỡ bình thường: chạm hai lần bằng ba ngón tay |
| Không rõ lý do | Chạy `mirra doctor` trong PowerShell để kiểm tra máy |

Nhật ký nằm ở `%LOCALAPPDATA%\Mirra\logs\mirra.log`.

## Riêng tư

- Hình, tiếng và phím gõ đi thẳng giữa iPhone và máy tính, không qua máy chủ nào.
- Cài đặt và khóa ghép đôi chỉ nằm trong `%LOCALAPPDATA%\Mirra`. Xóa `airplay_pairing.json` ở đó thì mọi iPhone phải nhập lại PIN.
- Không quảng cáo, không thu thập dữ liệu.

## Tự build

Cần có:

- [Rust](https://rustup.rs) với target `x86_64-pc-windows-gnu` (phiên bản ghi trong `rust-toolchain.toml`).
- [MSYS2](https://www.msys2.org) UCRT64 có `gcc` và `binutils`. Đặt `C:\msys64\ucrt64\bin` ở đầu `PATH`, nếu không có thể lỗi `ld returned 116`.
- Để có bộ giải mã đi kèm: mã nguồn [FFmpeg 7.1.6](https://ffmpeg.org/releases/) trong `.tools/ffmpeg-src/ffmpeg-7.1.6` và [NASM 3.02](https://www.nasm.us) trong `.tools/nasm/nasm-3.02`.

**1. Build bộ giải mã** (trong cửa sổ MSYS2):

```bash
scripts/build-ffmpeg-libs.sh
scripts/build-ffmpeg-dll.sh target/x86_64-pc-windows-gnu/release
```

**2. Build app** (trong PowerShell):

```powershell
cargo build --release --locked -p mirra-cli --target x86_64-pc-windows-gnu
```

**3. Đóng gói** vào `dist\Mirra`, mở bằng cách bấm đúp `mirra.exe`:

```powershell
.\scripts\package-portable.ps1
```

**Kiểm tra mã nguồn:**

```powershell
cargo test --locked --workspace --target x86_64-pc-windows-gnu
cargo clippy --locked --workspace --all-targets --target x86_64-pc-windows-gnu
```

## Dòng lệnh

`mirra.exe` không kèm tham số sẽ mở giao diện. Một số lệnh hữu ích:

| Lệnh | Việc làm |
| --- | --- |
| `mirra demo` | Mở cửa sổ iPhone với hình mẫu, không cần iPhone |
| `mirra doctor` | Kiểm tra máy tính; thêm `--fix` để sửa những lỗi sửa được |
| `mirra bluetooth-check` | Kiểm tra máy có điều khiển được iPhone qua Bluetooth không |
| `mirra connect --bluetooth` | Kết nối không dây từ dòng lệnh |
| `mirra airplay` | Chỉ nhận hình, không điều khiển |
| `mirra --help` | Xem tất cả lệnh |

Mirra còn có đường kết nối bằng cáp USB cho iOS 27 trở lên và chế độ WebDriverAgent. Hai đường này là phần nâng cao, chưa được thử đầy đủ.

## Cấu trúc mã nguồn

| Thư mục | Nội dung |
| --- | --- |
| `crates/mirra-cli` | Điểm khởi chạy, dòng lệnh, nối các phần với nhau |
| `crates/mirra-window` | Giao diện, cửa sổ iPhone, vẽ bằng GPU |
| `crates/mirra-video` | Nhận AirPlay, giải mã hình và tiếng |
| `crates/mirra-input` | Điều khiển qua Bluetooth, gõ tiếng Việt, dán chữ |
| `crates/mirra-ios` | Kết nối bằng cáp, truyền file |
| `crates/mirra-diagnostics` | Các bước của `mirra doctor` |
| `crates/mirra-core` | Cài đặt, kiểu dữ liệu và thông báo lỗi dùng chung |
| `crates/mirra-tui` | Bảng điều khiển trong cửa sổ dòng lệnh |
| `third_party/shairplay` | Thư viện nhận AirPlay, có chỉnh sửa |
| `scripts`, `packaging` | Build, đóng gói, bộ cài đặt, kiểm tra giấy phép |

## Giấy phép

Mirra phát hành theo giấy phép [MIT](LICENSE-MIT) hoặc [Apache-2.0](LICENSE-APACHE), tùy bạn chọn. Khi chia sẻ lại, hãy giữ nguyên hai file này.

Một số thành phần có giấy phép riêng:

- `third_party/shairplay`: LGPL-3.0 trở lên.
- FFmpeg (`mirra_ffmpeg.dll`): LGPL-2.1 trở lên, có thể thay bằng bản bạn tự build.
- IceScreen Touch (phần chạm qua Bluetooth): MIT.

Danh sách đầy đủ ở [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).

iPhone, iOS và AirPlay là nhãn hiệu của Apple Inc. Mirra là dự án độc lập, không do Apple làm ra hay bảo trợ.

---

## English

**Mirra** shows and controls your iPhone on a Windows PC, without a cable. Picture and sound come over AirPlay; mouse and keyboard go over Bluetooth. No jailbreak, no app on the iPhone, free.

**Requirements:** 64-bit Windows 11 with Wi-Fi and Bluetooth, and an iPhone on the same network. Tested with an iPhone 14 Pro Max on iOS 26.2 only.

**First use**

1. Put both devices on the same Wi-Fi and turn on Bluetooth.
2. On the iPhone, turn on **Settings > Accessibility > Zoom** (no need to zoom in).
3. Open `mirra.exe` and click **Connect**. Allow it through Windows Firewall if asked.
4. On the iPhone, open **Settings > Bluetooth** and choose your PC.
5. Open Control Center, tap **Screen Mirroring**, choose **Mirra**, and enter the 4-digit code shown on the PC.

**Known limits:** the iPhone must stay unlocked, Screen Mirroring has to be started on the iPhone each time, text can be pasted to the iPhone but not copied back, and protected video may appear black.

**Build:** see [Tự build](#tự-build); the commands are the same.

**License:** [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). Bundled components have their own licences, listed in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).

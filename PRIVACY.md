# Privacy Policy — OpenRecover

**Effective Date:** 2026-12-07  
**Repository:** https://github.com/Cukkoo12/OpenRecover  

**[English](#english) · [Türkçe](#türkçe)**

---

## English

OpenRecover is an open-source, 100% offline data recovery utility for Windows, Linux, and macOS licensed under the MIT License.

### 1. Data Collection & Telemetry
- **Zero data collection:** OpenRecover does **not** collect, store, transmit, track, or sell any personal data, usage analytics, telemetry, crash reports, file lists, or recovered file contents. (The crash log described below is written on your computer only and is never sent.)
- **No network connections:** OpenRecover operates completely offline. It makes no outbound network requests and contains no ads, tracking SDKs, accounts, or license servers.

### 2. Local Disk & File Access
- **Read-only scanning:** When you select a local storage volume, physical disk, or disk image file (`.img`, `.dd`, `.raw`, `.bin`), OpenRecover reads storage sectors strictly on your local machine in read-only mode to locate recoverable files and generate local previews.
- **Resume files (local only):** To let an interrupted deep scan continue, OpenRecover saves its progress (the source's name and size, the scan settings and the offsets of the files found so far) in a small file in your per-user app-data folder (`%LOCALAPPDATA%\OpenRecover\resume` on Windows, `~/.local/state/openrecover/resume` on Linux). It never leaves your computer and is deleted when the scan completes, when you choose "Start over", or after 30 days.
- **Crash log (local only):** If the app hits an error, it notes the app and operating system version, the time and the technical cause in a small size-limited file in the same app-data folder (`%LOCALAPPDATA%\OpenRecover\crash.log` on Windows, `~/.local/state/openrecover/crash.log` on Linux; the Microsoft Store version may keep it in a per-package copy of that folder). An error text can include file or folder names. Nothing is sent: the report leaves your computer only if you copy it and paste it somewhere yourself.
- **User-controlled recovery output:** Recovered files are written solely to the destination folder you explicitly choose on your computer. A built-in same-volume write protection prevents accidentally writing recovered files back onto the scanned source partition.
- **Administrative privileges (Windows):** Reading raw local volumes (`C:`, `D:`, USB/SD block devices) on Windows requires local Administrator privileges granted through standard Windows UAC only when requested by the user. Disk image files can be scanned without Administrator privileges.

### 3. Third-Party Services
OpenRecover does not integrate with any third-party analytics, cloud storage, or advertising providers. External links (such as GitHub `github.com/Cukkoo12/OpenRecover` or the optional "Buy Me a Coffee" support link `buymeacoffee.com/Cukkoo`) are opened in your web browser only if you explicitly choose to click them. Donations are entirely voluntary and do not unlock any features in the app.

### 4. Contact
For privacy questions or security reports, please open an issue at:  
https://github.com/Cukkoo12/OpenRecover/issues

---

## Türkçe

OpenRecover; Windows, Linux ve macOS için MIT Lisansı ile sunulan, açık kaynaklı ve %100 çevrimdışı çalışan bir veri kurtarma aracıdır.

### 1. Veri Toplama ve Telemetri
- **Sıfır veri toplama:** OpenRecover hiçbir kişisel veriyi, kullanım istatistiğini, telemetriyi, hata raporunu, dosya listesini veya kurtarılan dosya içeriğini **toplamaz, saklamaz, iletmez ve paylaşmaz**. (Aşağıda anlatılan hata günlüğü yalnızca bilgisayarınıza yazılır ve hiçbir yere gönderilmez.)
- **Ağ bağlantısı yoktur:** Uygulama tamamen çevrimdışı çalışır. Dış sunuculara bağlantı kurmaz; reklam, izleme SDK’sı, hesap girişi veya lisans sunucusu içermez.

### 2. Yerel Disk ve Dosya Erişimi
- **Salt-okunur tarama:** Seçtiğiniz yerel disk bölümü, fiziksel sürücü veya disk imajı (`.img`, `.dd`, `.raw`, `.bin`) yalnızca bilgisayarınızda yerel olarak ve salt-okunur biçimde taranır; dosya önizlemeleri cihazınız içinde oluşturulur.
- **Devam dosyaları (yalnızca yerel):** Yarım kalan bir derin taramanın kaldığı yerden sürdürülebilmesi için OpenRecover ilerlemeyi (kaynağın adı ve boyutu, tarama ayarları ve o ana kadar bulunan dosyaların konumları) kullanıcı başına uygulama verisi klasöründeki küçük bir dosyaya kaydeder (Windows'ta `%LOCALAPPDATA%\OpenRecover\resume`, Linux'ta `~/.local/state/openrecover/resume`). Bu dosya bilgisayarınızdan çıkmaz; tarama bitince, "Baştan başla" dediğinizde ya da 30 gün sonra silinir.
- **Hata günlüğü (yalnızca yerel):** Uygulama bir hatayla karşılaşırsa uygulama ve işletim sistemi sürümünü, zamanı ve teknik nedeni aynı uygulama verisi klasöründeki boyutu sınırlı küçük bir dosyaya yazar (Windows'ta `%LOCALAPPDATA%\OpenRecover\crash.log`, Linux'ta `~/.local/state/openrecover/crash.log`; Microsoft Store sürümü bu klasörün pakete özel bir kopyasını kullanabilir). Hata metninde dosya veya klasör adları bulunabilir. Hiçbir şey gönderilmez: rapor bilgisayarınızdan yalnızca siz kopyalayıp bir yere yapıştırırsanız çıkar.
- **Kullanıcı kontrollü kayıt:** Kurtarılan dosyalar yalnızca kullanıcının açıkça seçtiği hedef klasöre yazılır. Taranan kaynak sürücünün üzerine yazılmasını engelleyen yerleşik koruma kilidi bulunur.
- **Yönetici izinleri (Windows):** Canlı yerel sürücülerin (`C:`, `D:`, USB/SD blok aygıtları) ham sektörlerini okumak için yalnızca kullanıcının talebi üzerine standart Windows UAC üzerinden yerel Yönetici yetkisi kullanılır. Disk imajları yönetici izni olmadan taranabilir.

### 3. Üçüncü Taraf Hizmetler
OpenRecover hiçbir üçüncü taraf analitik, bulut veya reklam hizmeti kullanmaz. Harici bağlantılar (GitHub `github.com/Cukkoo12/OpenRecover` veya isteğe bağlı "Buy Me a Coffee" destek bağlantısı `buymeacoffee.com/Cukkoo`) yalnızca siz tıkladığınızda web tarayıcınızda açılır. Bağış tamamen gönüllüdür ve uygulamada hiçbir özelliğin kilidini açmaz.

### 4. İletişim
Gizlilik veya güvenlik sorularınız için GitHub üzerinden bildirim açabilirsiniz:  
https://github.com/Cukkoo12/OpenRecover/issues

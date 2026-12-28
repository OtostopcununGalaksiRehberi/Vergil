<div align="center">

<img src="docs/assets/vergil-logo.svg" alt="Vergil" width="84" height="84" />

# Vergil

**Saf Tauri 2 + Rust ve yerel Android Jetpack Compose ile geliştirilmiş, sıfır sürtünmeli yerel AI kodlama ajanı izleyici ve uzaktan kontrol aracı.**

[English](README.md) | **Türkçe**

[![GitHub Release](https://img.shields.io/github/v/release/OtostopcununGalaksiRehberi/Vergil?style=flat-square)](https://github.com/OtostopcununGalaksiRehberi/Vergil/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg?style=flat-square)](LICENSE)
[![Desktop: Tauri 2 + Rust](https://img.shields.io/badge/Desktop-Tauri%202%20%2B%20Rust-orange?style=flat-square)](#masaüstü-desktopsrc-tauri)
[![Android: Kotlin + Compose](https://img.shields.io/badge/Android-Kotlin%20%2B%20Compose-3DDC84?style=flat-square)](#android-android)
[![Security: Tailscale Serve / Stealth 404](https://img.shields.io/badge/Security-Tailscale%20Serve%20%2F%20Stealth%20404-2ea44f?style=flat-square)](SECURITY.md)

</div>

---

## Mimari Akış

```mermaid
flowchart LR
    A["Yerel Projeler / CLI Ajanları / DeepSeek & Antigravity"] --> B["Vergil Masaüstü (Tauri 2 + Rust, 127.0.0.1:8787)"]
    B --> C["Tailscale Serve (Özel Ağ) / Sertleştirilmiş Funnel"]
    C --> D["Android Uygulaması + 4x2 Widget"]
```

## Temel Özellikler

| Alan | Yetenekler |
| :--- | :--- |
| **Saf Rust + Tauri 2 Masaüstü** | Python veya Node.js çalışma zamanı gerektirmeyen tek dosya yürütülebilir uygulama (`vergil.exe`), sistem tepsisinde arka plan çalışması, tek-örnek kilidi, isteğe bağlı oturum açılışında başlatma ve yerel **İstatistikler (`Stats`)** sekmesi. |
| **3 Katmanlı Pasif Algılama** | Proje durumunu öncelik sırasıyla otomatik algılar: (1) `.vergil/state.json` ve Ralph çalıştırıcı verisi, (2) IDE'leri hariç tutarak canlı CLI ajan süreç eşleşmesi (`agy`, `claude`, `codex`, `aider`, `opencode`, `goose`, `gemini`) ve (3) 300 saniye pencereli dosya hareketi (`ACTIVE`). |
| **Evrensel İlerleme & Güvenli Kontrol** | Tüm projelerde ortak ilerleme takibi (`sprint-status.yaml` BMAD → `.vergil/state.json` → `TASKS.md` / `TODO.md` / `PLAN.md`) ile yetenek tabanlı güvenli **Başlat** (sıkı `project_runners` beyaz listesi), **Hikâye Bitince Durdur** / **İptal** ve çift onaylı **Anında Durdur**. |
| **Kota & Kullanım Telemetrisi** | Antigravity kota çubukları ve yerel oturum istatistikleri (`7g`, `30g`, `tümü`), ayrıca yapılandırılabilir `usage_ledger_paths` taramasıyla DeepSeek API bakiye ve maliyet takibi. |
| **Yerel Android İstemci & Widget** | Tek taramalı dahili SVG QR eşleştirme ve telefon ana ekranından tek bakışta proje/kota özeti sunan 4x2 Glance widget içeren Jetpack Compose uygulaması (`vergil.apk`). |

---

## 5 Katmanlı Güvenlik Özeti

Vergil **özel ağ öncelikli** ve **fail-closed** mimariyle tasarlanmıştır (ayrıntılar için [SECURITY.md](SECURITY.md)):

1. **Özel Ağ Öncelikli Tailscale Erişimi:** Varsayılan önerilen mod **Tailscale Serve**'dir (yalnızca kendi özel tailnet cihazlarınız erişebilir; internete açılmaz). Telefonda Tailscale kullanılamayan durumlar için açık onaylı **Sertleştirilmiş Funnel** opsiyonel alternatif olarak sunulur.
2. **Gizli URL Yol Öneki (`/v/<32-hex>`):** İlk kayıtta işletim sistemi CSPRNG ile otomatik üretilir; tüm `/api/v1/*` uç noktaları bu önekin altına yuvalanır ve token yenilendiğinde birlikte döndürülür.
3. **Gizli Mod — Stealth `404` (`server.stealth_mode: true`):** Yetkisiz istekler, hız sınırına takılan istemciler ve geçersiz yollar boş `404 Not Found` yanıtı ve sertleştirme başlıkları (`nosniff`, `DENY`, `no-referrer`, `no-store`, `noindex, nofollow`) döner; herkese açık OpenAPI/Swagger ucu yoktur.
4. **Güvenli Port Aralığı & Sahiplik Kilidi:** Yalnızca ayrıcalıksız portlara (`1024–49151`) izin verilir. Tailscale Serve/Funnel komutları yalnızca Vergil sunucusunun aktif olarak dinlediği portu kabul eder ve port değişiminde eski yönlendirmeyi otomatik taşır veya kapatır.
5. **Sabit Zamanlı Doğrulama, Anti-Spoofing & Sınırlar:** `/api/v1/health` dahil tüm uç noktalar `subtle` sabit zamanlı doğrulamalı 256-bit Bearer token, loopback arkasında yalnızca en sağdaki `X-Forwarded-For` değerinden istemci IP çıkarımı, sınırlı bellekli IP kilitleme (rate limiter) ve `16 KiB` istek gövdesi sınırı ile korunur.

---

## Hızlı Kurulum (Hazır Sürümler — Kod Derleme Yok)

Kaynak kod klonlamanıza, çalışma zamanı kurmanıza veya derleme yapmanıza gerek yoktur.

### 1. Windows PC Kurulumu (`vergil.exe`)

1. [**GitHub Releases**](https://github.com/OtostopcununGalaksiRehberi/Vergil/releases/latest) sayfasından en güncel **`vergil.exe`** dosyasını indirip kalıcı bir klasöre (ör. `C:\Tools\Vergil\`) taşıyın.
2. **`vergil.exe`** dosyasına çift tıklayın. İlk açılışta koyu tema kurulum penceresi açılır:
   - **Adım 1 (`Kurulum & QR`):** İzlenen proje klasörlerini ekleyip **Hızlı Kaydet**'e basın (256-bit Bearer token ve `/v/<32-hex>` gizli yol öneki otomatik üretilir).
   - **Adım 2 (`Tailscale & Erişim Modu`):** Tailscale durumunu kontrol edip erişim modunu seçin:
     - **Özel Ağ Modu (`tailscale serve`) — Önerilen Varsayılan:** Sunucu internete açılmaz; yalnızca kendi tailnet cihazlarınızdan HTTPS üzerinden erişilir.
     - **Sertleştirilmiş Funnel (`tailscale funnel`) — Opsiyonel Alternatif:** Telefonda Tailscale olmadan erişim gerektiğinde gizli yol öneki, Bearer token, hız sınırı ve Stealth `404` korumasıyla internetten HTTPS erişimi sağlar.
   - **Adım 3 (`Telefon Eşleştirme QR Kodu`):** Dahili SVG QR kodunu Android uygulamasından okutun (adres biçimi: `https://your-pc.tailXXXX.ts.net/v/<32-hex>`).
3. Pencereyi kapattığınızda Vergil **sistem tepsisinde** arka planda çalışmaya devam eder. Otomatik başlatma için **Ayarlar** sekmesini, `~/.vergil/server.log` için üst çubuktaki log düğmesini kullanabilirsiniz.

#### Windows SmartScreen Notu

`vergil.exe`, ücretli kod imzalama sertifikası bulunmayan açık kaynaklı bir çalıştırılabilir dosyadır. İlk çalıştırmada Windows Defender SmartScreen *"Windows kişisel bilgisayarınızı korudu"* uyarısı gösterebilir:

1. **Ek bilgi** bağlantısına tıklayın.
2. **Yine de çalıştır** seçeneğini seçin.

İndirme bütünlüğünü sürüm sayfasındaki `SHA256SUMS.txt` dosyasıyla doğrulayabilirsiniz:

```powershell
Get-FileHash .\vergil.exe -Algorithm SHA256
```

### 2. Android Uygulaması (`vergil.apk`) & 4x2 Widget

1. [**GitHub Releases**](https://github.com/OtostopcununGalaksiRehberi/Vergil/releases/latest) sayfasından **`vergil.apk`** dosyasını telefonunuza kurun.
2. **Özel Ağ Modu (`tailscale serve`)** kullanıyorsanız telefonunuzdaki Tailscale uygulamasının aynı tailnet oturumuna bağlı olduğundan emin olun (Sertleştirilmiş Funnel modunda telefonda Tailscale gerekmez).
3. Vergil'i açın → **Ayarlar → QR Tara** (veya ilk açılışta **QR ile Eşleştir**) ile masaüstündeki QR kodu okutun.
4. Ana ekranda boş bir alana uzun basıp **Widget'lar → Vergil (4x2)** bileşenini ekleyin.

#### Android Pil Kısıtlaması Notu

Widget'ın arka planda kesintisiz güncellenmesi için Vergil'e pil kısıtlaması uygulanmaması önerilir:

- **HyperOS / MIUI (Xiaomi, Redmi, POCO):** *Ayarlar → Uygulamalar → Uygulamaları yönet → Vergil* → **Pil tasarrufu → Kısıtlama yok** seçin ve **Arka planda otomatik başlatma** ayarını açın.
- **Diğer Android Cihazlar (Samsung, Pixel vb.):** *Uygulama Bilgileri → Pil* → **Kısıtlanmamış** seçeneğini seçin.

---

## İsteğe Bağlı Güvenli Uzaktan Başlatma (`project_runners`)

Uzaktan proje başlatma güvenlik gereği **varsayılan olarak kapalıdır** (`security.allow_remote_start: false`). Yalnızca izin verdiğiniz projeleri telefondan başlatmak için `~/.vergil/config.yaml` dosyanıza sıkı beyaz listeli argüman dizileri ekleyin (kabuk yorumlayıcısı olmadan `shell=False` ile çalıştırılır; ham kabuk dizeleri reddedilir):

```yaml
security:
  allow_remote_start: true

project_runners:
  demo-app:
    command: ["powershell", "-NoProfile", "-File", "./scripts/run.ps1"]
    cwd: null
```

`cwd: null` bırakıldığında komut ilgili projenin kök dizininde çalışır. `deepseek.usage_ledger_paths` dahil tüm ayar örnekleri için [`config.example.yaml`](config.example.yaml) dosyasına bakabilirsiniz.

---

## Kaynak Koddan Derleme

### Masaüstü (`desktop/src-tauri/`)

Gereksinimler: **Rust (stable)**, **Cargo**, Tauri 2 sistem önkoşulları ve arayüz sözdizimi doğrulaması için **Node.js**.

```powershell
# Arayüz sözdizimi kontrolü
node --check desktop/ui/app.js

# Rust testleri, Clippy denetimi ve release derlemesi
cd desktop/src-tauri
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

Çıktı dosyası: `desktop/src-tauri/target/release/vergil.exe`.

> **Yapılandırma Öncelik Sırası:** Açık yol → `VERGIL_CONFIG` ortam değişkeni → `./config.yaml` (çalışma dizininde varsa) → `~/.vergil/config.yaml`.

### Android (`android/`)

Gereksinimler: **JDK 17** ve **Android SDK** (`compileSdk = 35`).

```powershell
cd android
.\gradlew.bat :app:assembleDebug :app:testDebugUnitTest --no-daemon
```

Opsiyonel release imzalama ortam değişkenleri: `VERGIL_KEYSTORE_PATH`, `VERGIL_KEYSTORE_PASSWORD`, `VERGIL_KEY_ALIAS`, `VERGIL_KEY_PASSWORD`.

---

## Dokümantasyon ve Topluluk

- **API Sözleşmesi:** [docs/api-v1.md](docs/api-v1.md)
- **Güvenlik Politikası:** [SECURITY.md](SECURITY.md)
- **Katkı Rehberi:** [CONTRIBUTING.md](CONTRIBUTING.md)
- **Lisans:** [MIT Lisansı](LICENSE)

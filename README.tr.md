<div align="center">

<img src="docs/assets/vergil-logo.svg" alt="Vergil" width="84" height="84" />

# Vergil

**Saf Rust + Tauri 2, `iroh` QUIC P2P ve yerel Android Jetpack Compose ile geliştirilmiş, sıfır kurulumlu yerel AI kodlama ajanı izleyici ve güvenli uzaktan kontrol aracı.**

[English](README.md) | **Türkçe**

[![GitHub Release](https://img.shields.io/github/v/release/OtostopcununGalaksiRehberi/Vergil?style=flat-square)](https://github.com/OtostopcununGalaksiRehberi/Vergil/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg?style=flat-square)](LICENSE)
[![Desktop: Tauri 2 + Rust](https://img.shields.io/badge/Desktop-Tauri%202%20%2B%20Rust-orange?style=flat-square)](#masaüstü-desktopsrc-tauri)
[![Android: Kotlin + Compose + UniFFI](https://img.shields.io/badge/Android-Kotlin%20%2B%20Compose%20%2B%20UniFFI-3DDC84?style=flat-square)](#android-android-ve-mobil-ffi-cratesvergil-mobile-ffi)
[![Transport: iroh QUIC P2P (Ed25519)](https://img.shields.io/badge/Transport-iroh%20QUIC%20P2P%20(Ed25519)-2ea44f?style=flat-square)](SECURITY.md)

</div>

---

## Mimari Akış

Sıfır hesap, sıfır harici VPN/ağ aracı, sıfır port yönlendirme ve sıfır açık HTTP portu. Masaüstü ve Android, kalıcı **Ed25519** anahtarlarıyla uçtan uca şifreli **`iroh` QUIC P2P** (`vergil/rpc/3`) üzerinden doğrudan haberleşir; yerel ağ/UDP delme mümkün olmadığında otomatik olarak şifreli **n0 röle** köprüsünü kullanır.

```mermaid
flowchart LR
    A["Yerel Projeler & AI Ajanları<br/>(6 Yerleşik AgentAdapter + .vergil.yaml)"] --> B["Vergil Masaüstü<br/>(Tauri 2 + Rust + iroh P2P Düğümü)"]
    B <-->|"Çift Yönlü Ed25519 QUIC<br/>Doğrudan UDP / Şifreli n0 Röle"| C["Android Uygulaması + 4x2 Glance Widget<br/>(Kotlin Compose + UniFFI Rust Çekirdeği)"]
```

## Temel Özellikler (v3.1)

| Alan | Yetenekler |
| :--- | :--- |
| **Saf Rust + Tauri 2 Masaüstü & Canlı `Projeler` Sekmesi** | Python veya Node.js gerektirmeyen tek dosya yürütülebilir konsol (`vergil.exe`), sol raylı gezinme konsolu, paylaşımlı durum önbelleğine sahip canlı **`Projeler`** sekmesi, canlı `vergil-runner.log` kuyruğu + olay akışı ve yerel Başlat/Durdur kontrolleri, 3 dokunsal izin anahtarı (`Log Akışı`, `Başlatma İzni`, `Durdurma İzni`), tek-örnek kilidi, oturum açılışında başlatma ve sistem tepsisindeyken **sıfır arka plan tarama yükü** ile arka plan çalışması. |
| **Akıllı Proje Keşfi & `AgentAdapter` Motoru** | Doğrudan tek proje klasörü ekleme desteği (`+ Klasör Seç`), `.git` öncesi proje manifestleri (`.vergil.yaml`, `Cargo.toml`, `package.json` vb.) ile keşif, klasör başına anlık proje sayısı ve öncelik sırasına göre pasif algılama yapan 6 yerleşik adaptör: **`VergilYaml`**, **`Claude Code`**, **`Antigravity`**, **`Codex CLI`**, **`Cline / Roo Code`** ve **`Generic CLI`** (`opencode`, `aider`, `goose`, `gemini` + 300 sn dosya etkinliği). |
| **2 dk Tek Kullanımlık QR Eşleştirme & İptal** | Sabit zamanlı doğrulanan 2 dakikalık tek kullanımlık SVG QR kodu ile Masaüstü ve Android arasında çift yönlü Ed25519 güveni kurulur. Eşli cihazlar konsoldan tek tıkla iptal (`Yetkiyi Kaldır`) edilebilir. |
| **SHA-256 Onaylı `.vergil.yaml`, PID Durdurma & İdempotent Kurulum** | İsteğe bağlı `.vergil.yaml` ile özel kart metrikleri ve `start_cmd` (`argv` dizisi zorunlu, kabuk sarıcıları yasak, proje içi `cwd`). Uzaktan başlatma, kullanıcı masaüstünde komutun **SHA-256** parmak izini onaylamadan asla çalışmaz. `stop_cmd` desteklenmez/yoksayılır; durdurma `.vergil/managed-runner.json` üzerinden OS PID + başlangıç zamanı doğrulamasıyla yapılır. Durum-farkında iki dallı idempotent AI ajan kurulumu için **[AGENT_SETUP.md](AGENT_SETUP.md)** (veya masaüstündeki tek tıkla **"Ajan Kurulum Promptunu Kopyala"** butonu). |
| **Kota & 5 Ajan Yerel Token İstatistikleri** | Antigravity kota çubukları ve **5 kodlama ajanı** için otomatik yerel token istatistikleri (`7g`, `30g`, `tümü`) — **Antigravity**, **Claude Code**, **Codex CLI**, **Cline** (Desktop SQLite + VS Code) ve **OpenCode** (`opencode.db` SQLite) — ayrıca DeepSeek API bakiye ve `usage_ledger_paths` takibi (yalnızca kullanımı olan ajan kartları görünür). |
| **Android Saf P2P İstemci & 4x2 Widget** | `vergil-mobile-ffi` (UniFFI + `iroh`) destekli saf P2P Jetpack Compose uygulaması (`vergil.apk`), tek taramalı QR eşleştirme ve telefon ana ekranından tek bakışta proje/kota özeti sunan 4x2 Glance widget. |

---

## Güvenlik Özeti

Vergil v3.1 **sıfır port maruziyeti** ve **fail-closed** ilkeleriyle tasarlanmıştır (tam şartname için [SECURITY.md](SECURITY.md)):

1. **Çift Yönlü Ed25519 `iroh` QUIC P2P:** Tüm trafik `vergil/rpc/3` ALPN üzerinde uçtan uca şifrelidir; n0 röleleri düz metin veriyi göremez ve hiçbir HTTP/TCP portu açılmaz.
2. **120 sn Tek Kullanımlık Eşleştirme & Anında Düşürme:** Yetkisiz peer bağlantıları tek bayt RPC okunmadan `401 UNAUTHORIZED` koduyla anında kapatılır. Eşleştirme jetonu yalnızca bellekte 120 saniye yaşar, `subtle::ConstantTimeEq` ile doğrulanır ve ilk kullanımda tüketilir.
3. **Sınırlı Çerçeveleme:** Bellek tahsisinden önce sıkı `16 KiB` istek ve `2 MiB` yanıt çerçeve limitleri uygulanır.
4. **SHA-256 & TOCTOU Korumalı Komut Onayı:** `.vergil.yaml` `start_cmd` yalnızca `argv` dizilerini kabul eder (`sh -c`, `cmd /C`, `powershell -Command` reddedilir), `cwd` proje köküne kilitlenir, `stop_cmd` yoksayılır ve onaylar depo dışında (`approved_commands.json`) saklanır.
5. **Gizlilik Kilidi & Loglarda Sıfır Gizli Veri:** `security.allow_remote_logs` kapatıldığında uzak canlı olay/log önizlemeleri temizlenir; özel anahtarlar, eşleştirme jetonları ve API anahtarları `~/.vergil/server.log` dosyasına asla yazılmaz.

---

## Hızlı Kurulum (Hazır Sürümler — Kod Derleme Yok)

Hesap oluşturmanıza, harici VPN uygulaması kurmanıza, port yönlendirmenize veya kaynak kod derlemenize gerek yoktur.

### 1. Windows Masaüstü (`vergil.exe`)

1. [**GitHub Releases**](https://github.com/OtostopcununGalaksiRehberi/Vergil/releases/latest) sayfasından en güncel **`vergil.exe`** dosyasını indirip kalıcı bir klasöre (ör. `C:\Tools\Vergil\`) taşıyın.
2. **`vergil.exe`** dosyasını açın. P2P düğümü otomatik olarak başlar:
   - **`+ Klasör Seç`** butonuyla üst çalışma klasörlerinizi veya doğrudan tek bir proje klasörünü ekleyin (klasör başına anlık proje sayısı gösterilir).
   - Sağ odak panelindeki **`Eşleştirme QR'ı Üret (2 dk)`** butonuna basıp tek kullanımlık QR kodu üretin.
   - *(Opsiyonel)* İdempotent, durum-farkında AI ajan kurulumu için **`Ajan Kurulum Promptunu Kopyala`** butonunu kullanın veya AI ajanınıza [`AGENT_SETUP.md`](AGENT_SETUP.md) dosyasını gösterin.
3. Pencereyi kapattığınızda Vergil **sistem tepsisinde** arka planda P2P bağlantısını canlı tutar. Uzaktan izinler, `.vergil.yaml` SHA-256 komut onayları, DeepSeek eşikleri ve Windows başlangıç ayarı için **Ayarlar** sekmesini kullanın.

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
2. Vergil'i açın → **QR ile Eşleştir** (veya **Ayarlar → QR Tara**) ile masaüstündeki 2 dakikalık QR kodu okutun.
3. Ana ekranda boş bir alana uzun basıp **Widget'lar → Vergil (4x2)** bileşenini ekleyin.

#### Android Pil Kısıtlaması Notu

Widget'ın arka planda kesintisiz güncellenmesi için Vergil'e pil kısıtlaması uygulanmaması önerilir:

- **HyperOS / MIUI (Xiaomi, Redmi, POCO):** *Ayarlar → Uygulamalar → Uygulamaları yönet → Vergil* → **Pil tasarrufu → Kısıtlama yok** seçin ve **Arka planda otomatik başlatma** ayarını açın.
- **Diğer Android Cihazlar (Samsung, Pixel vb.):** *Uygulama Bilgileri → Pil* → **Kısıtlanmamış** seçeneğini seçin.

---

## İsteğe Bağlı Ajan Entegrasyonu (`.vergil.yaml`)

Sıfır kurulumlu pasif izleme ve 5 ajan için yerel token istatistikleri ek ayar olmadan çalışır. Durum-farkında idempotent AI ajan kurulumu (ilk kurulum ve mevcut kurulum ayrımı), özel proje metrikleri veya masaüstü SHA-256 onaylı `start_cmd` tanımlamak için makine-dostu **[`AGENT_SETUP.md`](AGENT_SETUP.md)** rehberine ve tüm yerel ayarlar için **[`config.example.yaml`](config.example.yaml)** dosyasına bakabilirsiniz.

---

## Kaynak Koddan Derleme

### Masaüstü (`desktop/src-tauri/`)

Gereksinimler: **Rust (stable)**, **Cargo**, Tauri 2 sistem önkoşulları ve arayüz sözdizimi doğrulaması için **Node.js**.

```powershell
# Arayüz sözdizimi kontrolü
node --check desktop/ui/app.js

# Workspace testleri, Clippy denetimi ve masaüstü release derlemesi
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p vergil-desktop
```

Çıktı dosyası: `target/release/vergil.exe`.

> **Yapılandırma Öncelik Sırası:** Açık yol → `VERGIL_CONFIG` ortam değişkeni → `./config.yaml` (çalışma dizininde varsa) → `~/.vergil/config.yaml`.

### Android (`android/`) ve Mobil FFI (`crates/vergil-mobile-ffi/`)

Gereksinimler: **JDK 17**, **Android SDK** (`compileSdk = 35`), **Android NDK** ve **`cargo-ndk`** (`aarch64-linux-android` Rust hedefi).

```powershell
# arm64-v8a için Rust UniFFI P2P kütüphanesini derle
cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs build --release -p vergil-mobile-ffi

# Android birim testleri ve APK derlemesi
cd android
.\gradlew.bat :app:testDebugUnitTest :app:assembleDebug --no-daemon
```

Opsiyonel release imzalama ortam değişkenleri: `VERGIL_KEYSTORE_PATH`, `VERGIL_KEYSTORE_PASSWORD`, `VERGIL_KEY_ALIAS`, `VERGIL_KEY_PASSWORD`.

---

## Dokümantasyon ve Topluluk

- **Ajan Kurulum Şartnamesi:** [AGENT_SETUP.md](AGENT_SETUP.md)
- **Örnek Yapılandırma:** [config.example.yaml](config.example.yaml)
- **Güvenlik Politikası:** [SECURITY.md](SECURITY.md)
- **Katkı Rehberi:** [CONTRIBUTING.md](CONTRIBUTING.md)
- **Lisans:** [MIT Lisansı](LICENSE)

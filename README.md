# Vergil

**Vergil**, yerel bilgisayarınızda çalışan AI ajanlarını, Git projelerinizi, model kotalarınızı ve kullanım istatistiklerinizi Android telefonunuzdan güvenli biçimde izlemenizi ve gerektiğinde uzaktan durdurmanızı sağlayan hafif bir PC sunucusu (`vergil.exe`) ve Android uygulamasından (`vergil.apk`) oluşur.

- **Canlı Proje Takibi:** Git dalı/değişiklikleri, BMAD sprint ilerlemesi ve Ralph çalıştırıcı olay akışı.
- **Güvenli Kill-Switch:** Zarif durdurma (`graceful`), iptal ve zorla durdurma (`force`) seçenekleri.
- **Kota & İstatistikler:** Antigravity kota çubukları, DeepSeek bakiyesi ve yerel oturum kullanım istatistikleri (`7 Gün`, `30 Gün`, `Tüm Zamanlar`).
- **4x2 Ana Ekran Widget'ı:** Telefon ana ekranından tek bakışta durum ve kota özeti.

---

## Hızlı Kurulum (GitHub Releases — Kod Derleme Yok)

Kod klonlamanıza, Python kurmanıza veya APK derlemenize gerek yoktur.

### 1. Windows PC Kurulumu (`vergil.exe`)

1. Bu deponun [**Releases**](https://github.com/OtostopcununGalaksiRehberi/Vergil/releases/latest) sayfasından en güncel **`vergil.exe`** dosyasını indirin ve kalıcı bir klasöre (ör. `C:\Tools\Vergil\`) taşıyın.
2. **`vergil.exe`** dosyasına çift tıklayın. Kurulum sihirbazı tüm adımları otomatik olarak yönlendirir:
   - **Tailscale Kurulumu:** Bilgisayarda Tailscale yoksa onayınızla `winget` üzerinden otomatik kurar (veya indirme sayfasını tarayıcıda açar).
   - **Tailscale Girişi:** Oturum açık değilse tarayıcıda giriş ekranını açar ve bağlantı kurulana kadar bekler.
   - **Tailscale Funnel Onayı:** `tailscale funnel --bg 8787` komutunu çalıştırır; onay bağlantısı gerekirse tarayıcıda açar. Sayfada **Enable** butonuna tıklayıp konsolda `Enter` tuşuna basmanız yeterlidir.
   - **Yapılandırma & Güvenlik:** HTTPS adresinizi otomatik alır, 256-bit Bearer token üretir ve `~/.vergil/config.yaml` dosyasını kaydeder.
   - **Otomatik Başlangıç:** İsterseniz Windows açılışında siyah konsol penceresi açmadan arka planda çalışacak zamanlanmış görevi kurar ve sunucuyu hemen başlatır.
   - **Tarayıcıda QR Kod:** Eşleştirme QR kodunu hem konsolda gösterir hem de tarayıcınızda yerel, dış ağ isteği yapmayan bir HTML sayfası olarak açar.
3. Kurulumdan sonra `vergil.exe` dosyasına tekrar çift tıkladığınızda doğrudan yönetim menüsü açılır (QR gösterme, sunucuyu çalıştırma, başlangıç servisini yenileme veya kurulumu sıfırlama).

### 2. Android Kurulumu (`vergil.apk`)

1. [**Releases**](https://github.com/OtostopcununGalaksiRehberi/Vergil/releases/latest) sayfasından **`vergil.apk`** dosyasını telefonunuza indirip kurun.
2. Vergil uygulamasını açın → **Ayarlar → QR Tara** seçeneğine dokunun.
3. Bilgisayar tarayıcınızda açılan QR kodunu okutun — bağlantı adresi ve güvenlik anahtarı otomatik olarak kaydedilir.

---

## Windows SmartScreen Notu

`vergil.exe`, açık kaynaklı ve ücretli kod imzalama sertifikası bulunmayan bir çalıştırılabilir dosyadır. İlk çalıştırmada Windows Defender SmartScreen **"Windows kişisel bilgisayarınızı korudu"** uyarısı gösterebilir:

1. Uyarı penceresinde **Ek bilgi** bağlantısına tıklayın.
2. **Yine de çalıştır** butonunu seçin.

İsterseniz indirdiğiniz dosyanın bütünlüğünü Release sayfasındaki `SHA256SUMS.txt` dosyasıyla PowerShell üzerinden doğrulayabilirsiniz:

```powershell
Get-FileHash .\vergil.exe -Algorithm SHA256
```

---

## 4x2 Ana Ekran Widget'ı & Pil Ayarı

Vergil uygulamasını kurduktan sonra ana ekranınıza boş bir alana uzun basıp **Widget'lar → Vergil (4x2)** bileşenini ekleyebilirsiniz.

Arka plan yenilemelerinin kesintisiz çalışması için telefonunuzda pil kısıtlamasını kaldırmanız önerilir:

- **HyperOS / MIUI (Xiaomi, Redmi, POCO):**
  1. *Ayarlar → Uygulamalar → Uygulamaları yönet → Vergil*
  2. **Pil tasarrufu** → **Kısıtlama yok** olarak seçin.
  3. **Arka planda otomatik başlatma** seçeneğini etkinleştirin.
- **Diğer Android Cihazlar (Samsung, Pixel vb.):**
  1. *Uygulama Bilgileri → Pil* → **Kısıtlanmamış** seçeneğini seçin.

---

## İsteğe Bağlı Güvenli Uzaktan Başlatma (`project_runners`)

Telefondan bir projeyi uzaktan başlatma özelliği güvenlik gereği **varsayılan olarak kapalıdır** (`security.allow_remote_start: false`).

Yalnızca kendi belirlediğiniz projelerde bu özelliği açmak isterseniz `~/.vergil/config.yaml` (veya geliştirici modunda `./config.yaml`) dosyanıza aşağıdaki gibi yalnızca beyaz listeye alınmış argüman dizileri ekleyin (`shell=False`, ham kabuk komutu kabul edilmez):

```yaml
security:
  allow_remote_start: true

project_runners:
  my-project:
    command: ["powershell", "-NoProfile", "-File", "./scripts/run.ps1"]
    cwd: null
```

`cwd: null` bırakıldığında komut ilgili proje klasöründe çalışır.

---

## Geliştirici / Kaynak Koddan Kurulum

### Sunucu (`server/`)

Gereksinimler: **Python 3.11+**

```powershell
cd server
python -m venv .venv
.\.venv\Scripts\Activate.ps1
pip install -e ".[dev,build]"
```

Temel CLI komutları:

```powershell
# Rehberli kurulum (Tailscale + Funnel + config + servis + tarayıcıda QR)
vergil setup

# Manuel / gelişmiş kurulum
vergil init

# Sunucuyu çalıştır
vergil run

# Eşleştirme QR kodunu terminalde ve tarayıcıda göster
vergil qr --browser

# Yerel sunucu sağlık kontrolü
vergil status

# Windows başlangıç servisini kur / kaldır
vergil service install
vergil service uninstall
```

Testleri çalıştırma ve yerel `vergil.exe` derleme:

```powershell
cd server
pytest -v
pyinstaller --clean --noconfirm vergil.spec
.\dist\vergil.exe --help
```

> **Yapılandırma Önceliği:** `--config` verilmediğinde Vergil önce çalışma dizinindeki `./config.yaml` dosyasına bakar; yoksa `~/.vergil/config.yaml` dosyasını kullanır.

### Android (`android/`)

Gereksinimler: **JDK 17** ve Android SDK (`compileSdk = 35`).

```powershell
cd android
.\gradlew.bat :app:assembleDebug :app:testDebugUnitTest --no-daemon
```

Release APK imzalaması için ortam değişkenleri (opsiyonel; tanımlıysa `release` buildType otomatik imzalanır):

- `VERGIL_KEYSTORE_PATH`
- `VERGIL_KEYSTORE_PASSWORD`
- `VERGIL_KEY_ALIAS`
- `VERGIL_KEY_PASSWORD`

GitHub Actions üzerinde otomatik imzalı release oluşturmak için depo **Secrets** alanına `VERGIL_KEYSTORE_BASE64`, `VERGIL_KEYSTORE_PASSWORD`, `VERGIL_KEY_ALIAS` ve `VERGIL_KEY_PASSWORD` değerlerini ekleyip `v*` etiketi (`git tag v1.0.0 && git push --tags`) göndermeniz yeterlidir.

---

## Güvenlik Tasarımı

- Tüm `/api/v1/*` uç noktaları 256-bit Bearer token gerektirir; varsayılan/boş token ile sunucu fail-closed çalışır.
- Public `/docs`, `/redoc` ve `/openapi.json` uç noktaları kapalıdır.
- IP bazlı başarısız kimlik doğrulama hız sınırlaması (rate-limit / lockout) aktiftir.
- Uzaktan başlatma varsayılan olarak kapalıdır ve yalnızca açıkça tanımlanan `project_runners` komut listelerine izin verir.
- Gerçek `config.yaml` ve imza anahtarları (`*.jks`, `*.keystore`) `.gitignore` kapsamındadır ve asla depoya gönderilmez.

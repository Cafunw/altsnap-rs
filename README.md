# AltSnap (Rust portu)

[AltSnap](https://github.com/RamonUnch/AltSnap)'in Rust'a aktarılmış hâli: **Alt basılıyken pencerenin herhangi bir yerinden tutup taşı, boyutlandır; tık, tekerlek ve klavyeyle pencere eylemleri yap.**
Windows 10 1703 ve üstü içindir. XP/7 desteği bilerek bırakıldı.

## Kurulum

```powershell
cargo build --release
```

Çıktı: `target\release\AltSnap.exe` (~640 KB, tek dosya, DLL yok). Çalıştırınca sistem tepsisine yerleşir.

- **Tepsi simgesi:** sol tık kapatır/açar, çift tık ayarları açar, orta tık `AltSnap.ini` dosyasını açar, sağ tık menüyü açar (ayarlar, bölgeler, güncelleme, çıkış).
- **Windows açılışında başlatma:** Ayarlar > General > "Start AltSnap when logging on". Kayıt exe'nin o anki yolunu tutar: önce exe'yi kalıcı bir klasöre koyun, sonra açın.
- **Ayarlar** önce exe'nin yanındaki, yoksa `%APPDATA%\AltSnap\AltSnap.ini` dosyasından okunur. Orijinal AltSnap'in ayar dosyası ve `Lang\*.ini` dil dosyaları olduğu gibi kullanılabilir.

## Diller

Menüler ve ayarlar altı dilde: English, Deutsch, Français, Italiano, Polski, Türkçe. Hepsi exe'nin içindedir, ek dosya gerekmez.

- **Seçim:** ilk açılışta Windows'un görüntü dili kullanılır, karşılığı yoksa İngilizce. Değiştirmek için: Ayarlar > General (Genel) > Language (Dil), ya da `AltSnap.ini` içinde `[General] Language=tr-TR` (`Auto`: Windows'unki).
- **Başka diller:** AltSnap'in [`Lang\*.ini`](https://github.com/RamonUnch/AltSnap/tree/main/Lang) dosyalarını exe'nin yanındaki `Lang` klasörüne koyun. Aynı kodlu dosya, exe'nin içindekinin yerine geçer.
- **Çeviriyi düzeltmek için:** [assets/lang/](assets/lang/) içindeki dosyayı (UTF-8) değiştirip yeniden derleyin.

## Otomatik güncelleme

AltSnap açıldıktan bir dakika sonra ve ardından 6 saatte bir bu deponun en son GitHub sürümüne bakar (çevrimdışıysa 15 dakikada bir yeniden dener). Yeni sürüm varsa `AltSnap.exe`'yi indirir, GitHub'ın verdiği SHA-256 ile doğrular ve çalışan exe'nin yerine koyar. Bilgisayar bir dakika boş kalınca (ayar penceresi kapalı ve AltSnap etkinken) yeni sürümle kendini yeniden başlatır.

- **Tepsi menüsü:** "Check for updates" hemen denetler ve sonucu gösterir; "Automatic updates" otomatik güncellemeyi açar/kapatır (`[General] AutoUpdate=0`).
- **Geri dönüş:** önceki sürüm, yenisi ilk denetimini yapana kadar `AltSnap.exe.old` olarak durur. Yeni sürüm açılmazsa bu dosyanın adını `AltSnap.exe` yapın.
- **Sınır:** SHA-256 bozuk indirmeyi yakalar, ele geçirilmiş bir GitHub hesabını yakalamaz; exe imzalı değildir.
- **Yeni sürüm yayımlamak için:** `Cargo.toml` ve `res/altsnap.rc` içindeki sürümü artırın, `vX.Y.Z` etiketiyle bir sürüm oluşturup `target\release\AltSnap.exe` dosyasını `AltSnap.exe` adıyla ekleyin.

## Neler var

| Hareket | Ne yapar |
|---|---|
| Alt + sol sürükle | Taşı. Ekran kenarlarına ve diğer pencerelere yapışır. |
| Alt + sağ sürükle | Boyutlandır (3×3 bölge, ortası tüm yönlere). |
| Kenara/köşeye sürükle | Aero yarım/çeyrek ekran; geri çekince eski boyut. |
| Alt + çift tık | Büyüt/geri al (Ctrl: küçült, Shift: rulo). Sağ çift tık: kenara/köşeye yapıştır. |
| Alt + orta tık | Eylem menüsü (varsayılan). |
| Tık eylemleri (MMB, MB4, MB5, sürüklerken başka tuş) | Restore, Minimize, Maximize, MaximizeHV, Center, AlwaysOnTop (pin işaretiyle), Borderless, Close, Lower, Focus, Roll, Step, Kill, Pause/Resume, RevealExe, MinAllOther, MoveOnOff, pencere listeleri. |
| Alt + tekerlek | Ses, sessiz, saydamlık, Alt+Tab, yığın içinde gezinme, yatay kaydırma, yakınlaştırma, rulo. |
| Bölgeler | Shift ile sürükleyince tanımlı bölgelere/ızgaraya yapıştır; düzen değiştirme, FancyZones desteği. |
| Klavye kısayolları | `[KBShortcuts]` ile her eyleme genel kısayol; `Shrt0..ShrtZ` tuş dizileri. |
| Komut satırı | `-c` ayarlar, `-r` yeniden oku, `-h` simgeyi gizle, `-q` sessiz, `-m` çoklu örnek, `-e` yönetici, `-lN` düzen, `-afEYLEM` / `-apEYLEM` eylem çalıştır. |

## Orijinale göre düzeltilen kullanım hataları (seçmeler)

- Kenarlıksız tam ekran oyunlar, F11 tarayıcılar ve video oynatıcılar artık taşınmıyor; Alt+tık doğrudan uygulamaya gider (`FullScreen=1` eski davranış).
- Alt+harf, Alt+Tab, Alt+Del sürüklemeyi iptal eder; Ctrl+Alt+Del, kilit ekranı ve UAC sonrası takılı Alt/Ctrl/Shift kalmaz; kilit ekranına geçince süren sürükleme biter.
- Donmuş ya da meşgul pencereler kancayı ve sistem girdisini kilitleyemez (pin, Alt+Tab, sürükleme, menüler).
- Tek seferlik eylemlerden sonra menü çubuğu açılmaz; ters çevrilmiş fare tuşlarında tık doğru tuşla gider.
- Farklı ölçekli monitörlerde geri dönüş boyutu, görev çubuğu üstte/soldayken konum doğru.
- `taskkill` ve oturum kapanışında düzgün çıkış; tepsi simgesi kaybolursa geri eklenir.
- Klavye kısayolları (Kapat, Küçült, Kill...) ve Alt+tekerlekle ses donmuş pencerelerde de çalışır.
- Windows'un yavaş yanıt veren kancayı sessizce kaldırması AltSnap'i kalıcı olarak bozamaz: fare kancası her Alt basışında, klavye kancası kilit ekranından dönüşte yenilenir.

## Bilinen sınırlar

- **Donmuş programın "Yanıt vermiyor" penceresi:** bu pencere Windows'un `dwm.exe` sürecine aittir ve AltSnap'ten yüksek yetkidedir. Windows bu pencereye giden tıkları AltSnap'e göstermez (orijinal AltSnap'te de aynı). Donmuş bir programı kapatmak için `[KBShortcuts]` altında `Kill` eylemine bir kısayol atayın: kısayollar bu sınırdan etkilenmez ve AltSnap "Yanıt vermiyor" penceresini asıl programa eşler. İlk ~5 saniyede, pencere henüz bu hâle gelmeden, Alt+tıkla Kill de çalışır.
- **Yönetici olarak çalışan pencereler:** aynı nedenle, AltSnap yönetici olarak çalışmıyorsa bunlar taşınamaz (`-e` ya da `AlwaysElevate=1`).

## Tasarım

- **Bellek güvenliği:** `unsafe` yalnızca [src/win/](src/win/mod.rs) içindeki ince Win32 sarmalayıcılarında; diğer bütün modüllerde `#![forbid(unsafe_code)]`.
- **Kancalar hiç beklemez:** klavye/fare kancaları ana iş parçacığında çalışır; başka programı bekleyebilecek her iş işçi iş parçacığına gider. Ayar penceresi kendi iş parçacığında, yalnızca açıkken yaşar.
- **Az bellek:** fare kancası yalnızca gerektiğinde takılır; COM ses, menüler ve ayar penceresi ihtiyaç anında yüklenir; `ole32` gecikmeli yüklenir; dil dosyaları yalnızca gerekirse okunur.
- **Saf mantık ayrı ve testli:** yapışma, Aero, boyutlandırma, eylem ayrıştırma, bölgeler, tekerlek hesapları (155 birim testi).

## Ölçümler (Windows 11, x64)

| Durum | Çalışma kümesi | Özel bellek |
|---|---|---|
| Açılışta, boşta | ~250–400 KB | ~1,6 MB |
| Tüm testlerden sonra, boşta | ~0,4–1,5 MB | ~1,9–2,5 MB |
| Ayar penceresi açıkken | ~11 MB | — |

Canlı testler (34 kontrol, hepsi geçti): taşıma, boyutlandırma, Aero ve geri dönüş, çift tıkla büyütme, killkey, tam ekran pencereye dokunmama, tekerlekle saydamlık, her zaman üstte + pin, kenarlıksız, ortala, Ctrl+Alt+F9 kısayolu, `-af`, eylem menüsü, bölgeye yapışma, UWP Hesap Makinesi, tek örnek, ayar penceresi aç/kapa, düzgün çıkış. Ayrıca donmuş bir pencerede "her zaman üstte" yapılırken ana iş parçacığı en fazla 16 ms gecikti. Sonraki turda ses (Alt+tekerlek, sessiz durumları), Pause, Resume ve Kill de canlı geçti.

## Lisans

GPL-3.0, AltSnap'ten türetildiği için ([LICENSE.txt](LICENSE.txt)). Simgeler, çeviriler (birkaç düzeltme ve eklemeyle) ve dil dosyası biçimi AltSnap'ten alındı; çevirmenler Ayarlar > Hakkında sayfasında.

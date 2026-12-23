<div align="center">

<img src="src/assets/logo.svg" alt="NameToMedia logosu" width="112">

# NameToMedia

**Bir isim yazın, resimleri ve bilgileri tek tuşla bilgisayarınıza insin.**

[![Son sürüm](https://img.shields.io/github/v/release/halithuy184/NameToMedia?label=son%20s%C3%BCr%C3%BCm&color=f9cb33)](https://github.com/halithuy184/NameToMedia/releases/latest)
![Windows, Linux, macOS](https://img.shields.io/badge/Windows%20%7C%20Linux%20%7C%20macOS-142c4a)

[**İndir**](https://github.com/halithuy184/NameToMedia/releases/latest) · [Sürüm notları](CHANGELOG.md)

</div>

![Marie Curie aramasının sonuçları, koyu tema](docs/koyu.png)

NameToMedia, yazdığınız kişi ya da şirket hakkında açık kaynakları tarar. Önce resimleri, isterseniz biyografiyi, şirketleri, haberleri ve bağlantıları toplar. İstemediğiniz kareye tıklayıp üstünü çizersiniz, kalanlar düzenli klasörlere iner.

## Neler yapar?

- **Resim ağırlıklı arama.** Kişinin fotoğrafları önce gelir. Aynı adı taşıyan sokak, okul gibi sonuçlar ayıklanır.
- **İsteğe bağlı web resimleri.** Açarsanız haber siteleri gibi sıradan sayfalardaki, telifli olabilecek resimleri de arar. Başta kapalıdır.
- **Bağlı şirketler.** Kişinin yönettiği veya sahibi olduğu şirketlerin logolarını ve binalarını da bulur. Bir holdingin alt şirketlerine kadar iner.
- **Sınırı siz koyarsınız.** Arama başına en fazla kaç resim istediğinizi yazarsınız (10 ile 5000 arası).
- **Ne istediğinizi seçersiniz.** Resimler, biyografi, şirketler, haberler ve bağlantılar ayrı ayrı açılıp kapanır.
- **İsteğe bağlı kaynakça.** Siz istemedikçe eklenmez.
- **Kendini günceller.** Her açılışta yeni sürüme bakar, yenilikleri gösterir, siz onaylayınca kurar.
- **Açık ve koyu tema.** Başta sistem temanıza uyar, ayarlardan değiştirebilirsiniz.

![Açılış ekranı, açık tema](docs/acik.png)

## Kurulum

[Son sürüm](https://github.com/halithuy184/NameToMedia/releases/latest) sayfasından sisteminize uygun dosyayı indirin:

| Sistem | Dosya |
| --- | --- |
| Windows 10 ve 11 | `NameToMedia_…_x64-setup.exe` |
| macOS (Intel ve Apple Silicon) | `NameToMedia_…_universal.dmg` |
| Linux | `.AppImage`, `.deb` veya `.rpm` |

Windows'ta program `Program Files` klasörüne kurulur, bu yüzden kurulum yönetici izni ister.

> [!NOTE]
> Kurulum dosyaları henüz bir kod imzalama sertifikasıyla imzalanmıyor. Bu yüzden Windows "bilinmeyen yayıncı" uyarısı gösterir, macOS da ilk açılışta izin isteyebilir. Dosyayı yalnızca bu sayfadan indirin. Program içi güncellemeler ayrı bir anahtarla imzalanır ve kurulmadan önce doğrulanır.

## Bilgiler nereden geliyor?

| Ne | Kaynak |
| --- | --- |
| Resimler | Wikimedia Commons, Openverse, Wikipedia maddeleri |
| Web resimleri (isteğe bağlı) | Wikipedia maddelerinin kaynak gösterdiği sayfalar, resmî site ve oradaki ilgili sayfalar |
| Şirketler ve kurumlar | Wikidata, Wikipedia |
| Biyografi ve bağlantılar | Wikipedia, Wikidata |
| Haberler | GDELT (son üç ay) ve Wikipedia'da kaynak gösterilen haberler |

Siz değiştirmedikçe yalnızca serbest lisanslı resimler toplanır. Az bilinen kişilerin serbest lisanslı fotoğrafı az olabilir. "Web resimleri" seçeneği açıkken daha fazla sonuç gelir, ama bu resimlerin hakları sahiplerine aittir ve yayımlamak için izin gerekebilir. Program sitelerin `robots.txt` kurallarına uyar.

Resimlerin çoğu, yayımlandığında yapanın adının ve lisansının belirtilmesini ister. Yayımlayacaksanız "Kaynakça ekle" seçeneğini açın. Logoların marka hakları sahiplerine aittir.

## Geliştirme

[Rust](https://rustup.rs) ve [Tauri gereksinimleri](https://v2.tauri.app/start/prerequisites/) yeterlidir, Node.js gerekmez.

```
cargo install tauri-cli --locked
cargo tauri dev
```

Testler `src-tauri` içinde `cargo test`, gerçek servislere bağlanan testler `cargo test -- --ignored --test-threads=1` ile çalışır.

<details>
<summary>Yeni sürüm yayımlama</summary>

1. `src-tauri/tauri.conf.json` ve `src-tauri/Cargo.toml` içindeki sürümü artırın.
2. `CHANGELOG.md` dosyasına o sürümün başlığını ve değişikliklerini ekleyin. Sürüm sayfası ve programdaki güncelleme penceresi bu metni gösterir.
3. Değişikliği gönderin, sonra aynı sürümle etiket gönderin: `git tag v0.3.1`, `git push origin v0.3.1`.

GitHub üç sistem için derler ve hepsi bitince sürümü yayımlar. Depoda `TAURI_SIGNING_PRIVATE_KEY` adlı gizli değer (secret) tanımlı olmalıdır.

</details>

---

<div align="center">

<img src="src/assets/huysoftware.png" alt="Huy Software" height="48">

Designed by Huy Software

</div>

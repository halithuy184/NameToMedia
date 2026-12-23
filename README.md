<img src="src/assets/logo.svg" alt="" width="96">

# NameToMedia

Bir isim yazın; program o kişi veya kurum hakkında resim, haber, şirket bilgisi, biyografi ve bağlantıları toplasın, tek düğmeyle bilgisayarınıza indirsin. Windows, Linux ve macOS'ta çalışır.

**Huy Software** tarafından geliştirilmiştir.

## Kurulum

[Son sürüm](https://github.com/halithuy184/NameToMedia/releases/latest) sayfasından sisteminize uygun dosyayı indirin:

| Sistem | Dosya |
| --- | --- |
| Windows | `..._x64-setup.exe` |
| macOS (Intel ve Apple Silicon) | `..._universal.dmg` |
| Linux | `.AppImage`, `.deb` veya `.rpm` |

Program her açılışta yeni sürüm olup olmadığına bakar.

## Kaynaklar

- **Resimler:** Wikimedia Commons ve Openverse (yalnızca serbest lisanslı içerik)
- **Bağlı kurumlar:** Kişinin yönettiği, sahibi olduğu veya çalıştığı kurumlar, çatı şirketleri ve onların altındaki şirketler Wikidata üzerinden bulunur; logoları ve binaları Wikimedia Commons'tan alınır
- **Adet:** Arama başına en çok 200 ile 1000 arasında resim (ayarlardan seçilir). Az bilinen isimlerde serbest lisanslı bu kadar resim bulunmayabilir
- **Marka hakkı:** Logoların telifi serbest olsa bile marka hakları sahiplerine aittir
- **Haberler:** GDELT (son üç ay) ve Wikipedia maddelerinde kaynak gösterilen haberler
- **Şirketler, biyografi, bağlantılar:** Wikidata ve Wikipedia

Kaynakça varsayılan olarak kapalıdır. Resimlerin çoğu, yayımlandığında yapanın adının ve lisansın belirtilmesini ister; yayımlayacaksanız "Kaynakça ekle" seçeneğini açın.

## Geliştirme

[Rust](https://rustup.rs) ve [Tauri gereksinimleri](https://v2.tauri.app/start/prerequisites/) yeterlidir, Node.js gerekmez.

```
cargo install tauri-cli --locked
cargo tauri dev
```

Testler `src-tauri` içinde `cargo test`, gerçek servislere bağlanan testler `cargo test -- --ignored` ile çalışır.

## Yeni sürüm yayımlama

1. `src-tauri/tauri.conf.json` ve `src-tauri/Cargo.toml` içindeki sürümü artırın.
2. Değişikliği gönderin, sonra aynı sürümle etiket gönderin: `git tag v0.1.1`, `git push origin v0.1.1`.

GitHub üç sistem için derler ve hepsi bitince sürümü yayımlar. Depoda `TAURI_SIGNING_PRIVATE_KEY` adlı gizli değer (secret) tanımlı olmalıdır; güncellemeler bu anahtarla imzalanır.

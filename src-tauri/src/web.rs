//! Sıradan web sayfalarındaki resimler (telifli olabilir, kullanıcı açarsa taranır).
//!
//! Arama motoru kullanılmaz: Wikipedia maddelerinin kaynak gösterdiği sayfalardan ve resmî
//! siteden başlanır, isim geçen bağlantılar izlenir. Sitelerin robots.txt kurallarına uyulur.
use crate::{model::*, net, sources::Subject, text::*};
use futures_util::{stream, StreamExt};
use scraper::{ElementRef, Html, Selector};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;

const TIME: Duration = Duration::from_secs(70);
const MAX_PAGES: usize = 90;
const PAGES_PER_HOST: usize = 12;
const PAGE_BYTES: usize = 3 * 1024 * 1024;
const IMAGE_BYTES: usize = 15 * 1024 * 1024;
const MIN_SIDE: u32 = 250;
pub const LICENSE: &str = "Telifli olabilir";

/// Resim için taranmayan yerler: zaten taranan, giriş isteyen veya yalnızca kayıt tutan siteler.
const SKIP: &[&str] = &[
    "wikipedia.org", "wikimedia.org", "wikidata.org", "archive.org", "archive.today", "archive.is",
    "google.com", "books.google.com", "doi.org", "jstor.org", "worldcat.org", "viaf.org", "loc.gov",
    "facebook.com", "instagram.com", "x.com", "twitter.com", "tiktok.com", "linkedin.com", "youtube.com",
    "youtu.be", "pinterest.com", "imdb.com", "spotify.com", "ncbi.nlm.nih.gov", "treccani.it", "brockhaus.de",
];

// ---------------------------------------------------------------- robots.txt

#[derive(Clone, Default)]
struct Robots {
    rules: Vec<(bool, String)>,
}

fn rule_matches(rule: &str, path: &str) -> bool {
    let (rule, end) = match rule.strip_suffix('$') {
        Some(r) => (r, true),
        None => (rule, false),
    };
    let mut parts = rule.split('*');
    let Some(mut rest) = path.strip_prefix(parts.next().unwrap_or_default()) else { return false };
    let mut parts = parts.peekable();
    if parts.peek().is_none() {
        return !end || rest.is_empty();
    }
    while let Some(p) = parts.next() {
        if parts.peek().is_none() && end {
            return rest.ends_with(p);
        }
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    true
}

impl Robots {
    /// Önce programın adına yazılmış kurallar, yoksa herkes için olanlar geçerlidir.
    fn parse(text: &str) -> Self {
        let (mut own, mut any) = (vec![], vec![]);
        let (mut for_us, mut for_all, mut named, mut in_rules) = (false, false, false, false);
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or_default();
            let Some((key, value)) = line.split_once(':') else { continue };
            let value = value.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "user-agent" => {
                    if in_rules {
                        (for_us, for_all, in_rules) = (false, false, false);
                    }
                    for_all |= value == "*";
                    if value.eq_ignore_ascii_case("nametomedia") {
                        (for_us, named) = (true, true);
                    }
                }
                k @ ("allow" | "disallow") => {
                    in_rules = true;
                    if value.is_empty() {
                        continue;
                    }
                    let rule = (k == "allow", value.to_string());
                    if for_us {
                        own.push(rule.clone());
                    }
                    if for_all {
                        any.push(rule);
                    }
                }
                _ => {}
            }
        }
        Self { rules: if named { own } else { any } }
    }

    fn allows(&self, url: &Url) -> bool {
        let path = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_string(),
        };
        // En uzun kural kazanır; eşitlikte izin geçerlidir.
        self.rules
            .iter()
            .filter(|(_, r)| rule_matches(r, &path))
            .max_by_key(|(allow, r)| (r.len(), *allow))
            .is_none_or(|(allow, _)| *allow)
    }
}

// ---------------------------------------------------------------- Sayfa çözümleme

#[derive(Debug, PartialEq)]
struct Found {
    url: Url,
    title: String,
}

#[derive(Default)]
struct Page {
    images: Vec<Found>,
    links: Vec<Url>,
}

fn sel(s: &str) -> Selector {
    Selector::parse(s).expect("seçici")
}

fn web_url(base: &Url, raw: &str) -> Option<Url> {
    let mut u = base.join(raw.trim()).ok()?;
    u.set_fragment(None);
    // Yalnızca alan adları: yerel ağ adreslerine istek gönderilmez.
    let public = matches!(u.host(), Some(url::Host::Domain(d)) if d.contains('.') && !d.ends_with(".local"));
    (matches!(u.scheme(), "http" | "https") && public).then_some(u)
}

/// Aynı resmin sayfada sunulan en büyük boyu.
fn image_source(img: &ElementRef) -> Option<String> {
    let a = |k: &str| img.value().attr(k).filter(|v| !v.is_empty() && !v.starts_with("data:"));
    let largest = a("srcset").or(a("data-srcset")).and_then(|set| {
        set.split(", ")
            .filter_map(|c| {
                let mut p = c.split_whitespace();
                let url = p.next()?;
                let size: f64 = p.next().and_then(|d| d.trim_end_matches(['w', 'x', ',']).parse().ok()).unwrap_or(1.0);
                Some((size, url))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|c| c.1)
    });
    largest.or(a("data-original")).or(a("data-src")).or(a("data-lazy-src")).or(a("src")).map(String::from)
}

fn read_page(html: &str, base: &Url, names: &[String]) -> Page {
    let doc = Html::parse_document(html);
    let meta = |q: &str| {
        doc.select(&sel(q)).find_map(|m| m.value().attr("content")).map(|c| c.trim().to_string()).filter(|c| !c.is_empty())
    };
    let text = |e: ElementRef| e.text().collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
    let heading = meta(r#"meta[property="og:title"]"#)
        .or_else(|| doc.select(&sel("title")).next().map(text))
        .unwrap_or_default();
    let mut out = Page::default();
    let good = |title: &str| mentions(title, names) && !is_namesake_thing(title, names);
    let mut add = |raw: &str, title: &str| {
        let Some(url) = web_url(base, raw) else { return };
        let path = url.path().to_lowercase();
        let junk = path.ends_with(".svg") || ["logo", "default", "placeholder", "favicon", "avatar"].iter().any(|j| path.contains(j));
        if !junk && !out.images.iter().any(|f| f.url == url) {
            out.images.push(Found { url, title: title.chars().take(160).collect() });
        }
    };
    if good(&heading) {
        if let Some(i) = meta(r#"meta[property="og:image"]"#).or_else(|| meta(r#"meta[name="twitter:image"]"#)) {
            add(&i, &heading);
        }
    }
    for img in doc.select(&sel("img")) {
        let small = |k: &str| img.value().attr(k).and_then(|v| v.parse::<usize>().ok()).is_some_and(|n| n < 120);
        if small("width") || small("height") {
            continue;
        }
        let Some(src) = image_source(&img) else { continue };
        let caption = img
            .ancestors()
            .take(4)
            .filter_map(ElementRef::wrap)
            .find(|e| e.value().name() == "figure")
            .and_then(|f| f.select(&sel("figcaption")).next())
            .map(text)
            .unwrap_or_default();
        let alt = img.value().attr("alt").or(img.value().attr("title")).unwrap_or_default();
        if good(alt) {
            add(&src, alt);
        } else if good(&caption) {
            add(&src, &caption);
        }
    }
    let host = base.host_str().unwrap_or_default().trim_start_matches("www.").to_string();
    for a in doc.select(&sel("a[href]")) {
        let href = a.value().attr("href").unwrap_or_default();
        let Some(url) = web_url(base, href) else { continue };
        let same = url.host_str().is_some_and(|h| h.trim_start_matches("www.") == host);
        if same && url != *base && !out.links.contains(&url) && (good(&text(a)) || good(url.path())) {
            out.links.push(url);
        }
    }
    out
}

// ---------------------------------------------------------------- Tarama

struct Crawler<'a> {
    http: &'a reqwest::Client,
    robots: tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::OnceCell<Robots>>>>,
    /// Her siteye aynı anda tek sayfa isteği gider.
    turns: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

fn skipped(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    SKIP.iter().any(|s| host == *s || host.ends_with(&format!(".{s}")))
}

impl Crawler<'_> {
    /// En çok `max` bayt okur; `whole` isteniyorsa daha büyük dosya reddedilir.
    async fn get(&self, url: Url, max: usize) -> Option<(Url, Vec<u8>, String)> {
        let resp = self.http.get(url).timeout(Duration::from_secs(12)).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let at = resp.url().clone();
        let header = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_lowercase();
        let mut data = vec![];
        let mut body = resp.bytes_stream();
        while let Some(Ok(chunk)) = body.next().await {
            data.extend_from_slice(&chunk);
            if data.len() >= max {
                break;
            }
        }
        Some((at, data, header))
    }

    async fn allowed(&self, url: &Url) -> bool {
        let origin = url.origin().ascii_serialization();
        let cell = self.robots.lock().await.entry(origin.clone()).or_default().clone();
        let robots = cell
            .get_or_init(|| async {
                let Ok(at) = Url::parse(&format!("{origin}/robots.txt")) else { return Robots::default() };
                match self.http.get(at).timeout(Duration::from_secs(8)).send().await {
                    Ok(r) if r.status().is_success() => Robots::parse(&r.text().await.unwrap_or_default()),
                    // Dosya yoksa kural da yoktur; sunucu yanıt veremiyorsa site taranmaz.
                    Ok(r) if r.status().is_client_error() => Robots::default(),
                    _ => Robots { rules: vec![(false, "/".into())] },
                }
            })
            .await;
        robots.allows(url)
    }

    async fn page(&self, url: Url, names: &[String]) -> Option<(Url, Page)> {
        let host = url.host_str()?.to_string();
        let turn = self.turns.lock().unwrap().entry(host).or_default().clone();
        let _turn = turn.lock().await;
        if !self.allowed(&url).await {
            return None;
        }
        let (at, data, kind) = self.get(url, PAGE_BYTES).await?;
        if !kind.contains("html") {
            return None;
        }
        // Eski Türkçe siteler: windows-1254 / iso-8859-9
        let head = String::from_utf8_lossy(&data[..data.len().min(2048)]).to_lowercase();
        let turkish = ["1254", "8859-9"].iter().any(|c| kind.contains(c) || head.contains(c));
        let html = match turkish && std::str::from_utf8(&data).is_err() {
            true => data.iter().map(|b| latin5(*b)).collect(),
            false => String::from_utf8_lossy(&data).into_owned(),
        };
        let page = read_page(&html, &at, names);
        tokio::time::sleep(Duration::from_millis(300)).await;
        Some((at, page))
    }

    /// Resmi indirip gerçek boyutunu ve görünüş özetini çıkarır; bozuk ve küçük olanları eler.
    async fn check(&self, f: Found, page: &Url) -> Option<(u64, Image)> {
        let mut url = f.url;
        let _ = url.set_scheme("https");
        if !self.allowed(&url).await {
            return None;
        }
        let (_, data, _) = self.get(url.clone(), IMAGE_BYTES).await?;
        let (width, height, look) = tokio::task::spawn_blocking(move || {
            let img = image::load_from_memory(&data).ok()?;
            let (w, h) = (img.width(), img.height());
            (w >= MIN_SIDE && h >= MIN_SIDE && w <= h * 4 && !is_blank(&img)).then(|| (w, h, fingerprint(&img)))
        })
        .await
        .ok()??;
        let site = page.host_str().unwrap_or_default().trim_start_matches("www.").to_string();
        Some((
            look,
            Image {
                id: format!("w{url}"),
                group: "web",
                about: String::new(),
                title: f.title,
                thumb: url.to_string(),
                original: url.to_string(),
                large: url.to_string(),
                width: width.into(),
                height: height.into(),
                page: page.to_string(),
                author: site.clone(),
                license: LICENSE.into(),
                license_url: String::new(),
                provider: site,
            },
        ))
    }
}

/// Görünüş özeti (dHash): aynı fotoğrafın farklı boyları neredeyse aynı değeri verir.
fn fingerprint(img: &image::DynamicImage) -> u64 {
    let g = img.thumbnail_exact(9, 8).to_luma8();
    let mut bits = 0;
    for y in 0..8 {
        for x in 0..8 {
            bits = bits << 1 | u64::from(g.get_pixel(x, y)[0] > g.get_pixel(x + 1, y)[0]);
        }
    }
    bits
}

/// Neredeyse tek renk olan "resim yok" görselleri.
fn is_blank(img: &image::DynamicImage) -> bool {
    let g = img.thumbnail_exact(32, 32).to_luma8();
    let mut counts = [0u32; 32];
    g.pixels().for_each(|p| counts[usize::from(p[0]) / 8] += 1);
    counts.iter().max().is_some_and(|m| *m > 32 * 32 * 85 / 100)
}

/// Tören ve taziye haberlerinde çoğunlukla başkaları görünür; bunlar sona alınır.
fn is_ceremony(title: &str) -> bool {
    const WORDS: &[&str] = &[
        "cenaze", "ugurlan", "ugurladi", "taziye", "bassagligi", "mevlit", "anildi", "anma", "defnedil", "funeral", "condolence", "tribute",
    ];
    fold(title).split(' ').any(|w| WORDS.iter().any(|c| w.starts_with(c)))
}

/// Kişiyi gösterme ihtimali yüksek olanlar öne: tören dışı haberler, galerilerin ilk resimleri.
fn ranked(list: Vec<Image>) -> Vec<Image> {
    let mut times: HashMap<String, usize> = HashMap::new();
    let mut keyed: Vec<_> = list
        .into_iter()
        .map(|i| {
            let n = times.entry(i.title.clone()).or_default();
            *n += 1;
            ((is_ceremony(&i.title), *n > 3), i)
        })
        .collect();
    keyed.sort_by_key(|(k, _)| *k);
    keyed.into_iter().map(|(_, i)| i).collect()
}

/// Aynı fotoğrafın kopyalarından yalnızca en büyüğü kalır.
fn without_copies(mut found: Vec<(u64, Image)>) -> Vec<Image> {
    found.sort_by_key(|(_, i)| std::cmp::Reverse(i.width * i.height));
    let mut kept: Vec<(u64, Image)> = vec![];
    for (look, i) in found {
        if kept.iter().all(|(k, _)| (k ^ look).count_ones() > 7) {
            kept.push((look, i));
        }
    }
    kept.into_iter().map(|(_, i)| i).collect()
}

fn latin5(b: u8) -> char {
    match b {
        0xD0 => 'Ğ',
        0xDD => 'İ',
        0xDE => 'Ş',
        0xF0 => 'ğ',
        0xFD => 'ı',
        0xFE => 'ş',
        b => b as char,
    }
}

/// Wikipedia maddelerinin dış bağlantıları ve resmî site.
async fn starting_pages(http: &reqwest::Client, subject: &Subject) -> Vec<Url> {
    let mut raw: Vec<String> = subject.websites();
    for lang in ["tr", "en", "az", "de", "fr", "es"] {
        let Some(title) = subject.entity["sitelinks"][format!("{lang}wiki")]["title"].as_str() else { continue };
        let q = [
            ("action", "query"),
            ("format", "json"),
            ("formatversion", "2"),
            ("prop", "extlinks"),
            ("ellimit", "500"),
            ("titles", title),
        ];
        let Ok(data) = net::get_json(http, &format!("https://{lang}.wikipedia.org/w/api.php"), &q).await else { continue };
        let links = data["query"]["pages"][0]["extlinks"].as_array();
        raw.extend(links.into_iter().flatten().filter_map(|l| l["url"].as_str().map(String::from)));
    }
    let base = Url::parse("https://example.org/").expect("adres");
    let mut urls: Vec<Url> = raw.iter().filter_map(|r| web_url(&base, r)).collect();
    // Adresinde isim geçen sayfalar önce; sıralama gerisini bozmaz.
    urls.sort_by_key(|u| !mentions(u.path(), &subject.names));
    urls
}

pub async fn images(http: &reqwest::Client, subject: &Subject, limit: usize) -> Vec<Image> {
    let start = Instant::now();
    let crawler = Crawler { http, robots: Default::default(), turns: Default::default() };
    let mut queue = starting_pages(http, subject).await;
    let (mut seen, mut per_host, mut visited) = (HashSet::new(), HashMap::<String, usize>::new(), 0);
    let found: Mutex<Vec<(u64, Image)>> = Mutex::default();
    let tried: Mutex<HashSet<Url>> = Mutex::default();
    let (crawler, found, tried) = (&crawler, &found, &tried);
    // Başlangıç sayfaları, sonra onların isim geçen bağlantıları, sonra bir adım daha.
    for _ in 0..3 {
        let batch: Vec<Url> = std::mem::take(&mut queue)
            .into_iter()
            .filter(|u| {
                let n = per_host.entry(u.host_str().unwrap_or_default().to_string()).or_default();
                let ok = visited < MAX_PAGES && *n < PAGES_PER_HOST && !skipped(u) && seen.insert(u.clone());
                if ok {
                    *n += 1;
                    visited += 1;
                }
                ok
            })
            .collect();
        let left = TIME.saturating_sub(start.elapsed());
        if batch.is_empty() || left.is_zero() || found.lock().unwrap().len() >= limit {
            break;
        }
        let next: Mutex<Vec<Url>> = Mutex::default();
        let work = stream::iter(batch).for_each_concurrent(10, |url| {
            let next = &next;
            async move {
                let Some((at, page)) = crawler.page(url, &subject.names).await else { return };
                next.lock().unwrap().extend(page.links.into_iter().take(12));
                for f in page.images.into_iter().take(30) {
                    if !tried.lock().unwrap().insert(f.url.clone()) {
                        continue;
                    }
                    if let Some(i) = crawler.check(f, &at).await {
                        found.lock().unwrap().push(i);
                    }
                }
            }
        });
        // Süre dolarsa o ana kadar bulunanlar kullanılır.
        let _ = tokio::time::timeout(left, work).await;
        queue = next.into_inner().unwrap();
    }
    let mut list = ranked(without_copies(std::mem::take(&mut *found.lock().unwrap())));
    list.truncate(limit);
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn robots_rules_are_followed() {
        let r = Robots::parse(
            "User-agent: *\nDisallow: /ozel/\nAllow: /ozel/acik\nDisallow: /*.pdf$\n\nUser-agent: Baska\nDisallow: /",
        );
        assert!(r.allows(&u("https://a.com/haber/1")));
        assert!(!r.allows(&u("https://a.com/ozel/1")));
        assert!(r.allows(&u("https://a.com/ozel/acik/1")));
        assert!(!r.allows(&u("https://a.com/x/y.pdf")));
        assert!(r.allows(&u("https://a.com/x/y.pdf?a=1")));
        let own = Robots::parse("User-agent: *\nAllow: /\n\nUser-agent: NameToMedia\nDisallow: /");
        assert!(!own.allows(&u("https://a.com/")));
    }

    #[test]
    fn only_images_about_the_person() {
        let html = r#"<html><head><meta property="og:title" content="Ayşe Işık ödül aldı">
            <meta property="og:image" content="/buyuk.jpg"></head><body>
            <img src="/logo.png" alt="Ayşe Işık"><img src="/baska.jpg" alt="Hava durumu">
            <img src="data:image/gif;base64,x" data-src="/iki.jpg" alt="Ayse Isik törende">
            <figure><img src="k.jpg" srcset="k.jpg 300w, b.jpg 1200w"><figcaption>Ayşe Işık</figcaption></figure>
            <a href="/ayse-isik-roportaj">Oku</a><a href="/hava">Hava</a>
            <a href="https://baska.com/ayse-isik">x</a><a href="http://192.168.1.1/ayse-isik">x</a></body></html>"#;
        let p = read_page(html, &u("https://site.com/haber/1"), &["Ayşe Işık".into()]);
        let got: Vec<_> = p.images.iter().map(|f| f.url.path()).collect();
        assert_eq!(got, ["/buyuk.jpg", "/iki.jpg", "/haber/b.jpg"]);
        assert_eq!(p.links, [u("https://site.com/ayse-isik-roportaj")]);
    }

    #[test]
    fn resized_copies_look_the_same() {
        let photo = |w: u32, h: u32, k: f32| {
            image::DynamicImage::from(image::RgbImage::from_fn(w, h, |x, y| {
                let (x, y) = (x as f32 / w as f32, y as f32 / h as f32);
                let v = ((x * 9.0 * k).sin() * (y * 7.0 + k).cos() * 120.0 + 128.0) as u8;
                image::Rgb([v, v, v])
            }))
        };
        let (big, small, other) = (fingerprint(&photo(900, 600, 1.0)), fingerprint(&photo(320, 213, 1.0)), fingerprint(&photo(900, 600, 2.3)));
        assert!((big ^ small).count_ones() <= 7);
        assert!((big ^ other).count_ones() > 7);
        assert!(!is_blank(&photo(900, 600, 1.0)));
        assert!(is_blank(&image::DynamicImage::from(image::RgbImage::from_pixel(400, 300, image::Rgb([240; 3])))));
        assert!(is_ceremony("Ayşe Işık son yolculuğuna uğurlandı") && !is_ceremony("Ayşe Işık ödül aldı"));
    }

    #[tokio::test]
    #[ignore]
    async fn live_web_images() {
        let http = net::client();
        for name in ["Abdullah Kığılı", "Aziz Sancar"] {
            let t = Instant::now();
            let c = crate::sources::candidates(&http, name).await.unwrap();
            let sub = crate::sources::subject(&http, name, Some(c[0].id.clone())).await.unwrap();
            let list = images(&http, &sub, 200).await;
            println!("{name}: {} resim, {:?}", list.len(), t.elapsed());
            for i in &list {
                println!("  {}x{} {} | {}", i.width, i.height, i.provider, i.title);
            }
            assert!(!list.is_empty());
        }
    }
}

//! Seçilen bilgileri bilgisayara kaydeder.
use crate::{model::*, net, text::*};
use futures_util::{stream, StreamExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

const MAX_BYTES: u64 = 150 * 1024 * 1024;

/// Sunucu "yavaşla" dediğinde bütün indirmeler bu ana kadar birlikte bekler.
type Pause = Mutex<Instant>;

pub struct Plan {
    pub root: PathBuf,
    pub categories: Categories,
    pub original_size: bool,
    pub bibliography: bool,
}

pub struct Outcome {
    pub folder: PathBuf,
    pub saved: usize,
    pub failed: usize,
    /// İstenen boyu alınamayıp daha küçük kaydedilenler
    pub reduced: usize,
    pub cancelled: bool,
}

/// Var olan klasöre dokunmaz; gerekirse "Ad (2)" açar.
async fn new_folder(root: &Path, name: &str) -> std::io::Result<PathBuf> {
    tokio::fs::create_dir_all(root).await?;
    let base = safe_file_name(name);
    for n in 1..1000 {
        let dir = root.join(if n == 1 { base.clone() } else { format!("{base} ({n})") });
        match tokio::fs::create_dir(&dir).await {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
            Ok(()) => return Ok(dir),
        }
    }
    Err(std::io::Error::other("Çok fazla aynı adlı klasör var"))
}

/// Kişinin resimleri doğrudan "Resimler" içinde, diğerleri alt klasörlerde durur.
fn group_folder(group: &str) -> &'static str {
    match group {
        "logo" => "Logolar/",
        "company" => "Şirketler ve kurumlar/",
        "related" => "İlgili resimler/",
        "web" => "Web resimleri (telifli olabilir)/",
        _ => "",
    }
}

/// Dosya türünü adresten değil, içeriğin ilk baytlarından belirler.
fn image_extension(head: &[u8]) -> Option<&'static str> {
    match head {
        [0xFF, 0xD8, 0xFF, ..] => Some("jpg"),
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        [b'G', b'I', b'F', b'8', ..] => Some("gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("webp"),
        _ => {
            let text = String::from_utf8_lossy(head);
            let text = text.trim_start_matches('\u{feff}').trim_start();
            let xml = text.starts_with("<?xml") || text.starts_with("<!--") || text.starts_with("<!DOCTYPE svg");
            (text.starts_with("<svg") || (xml && text.contains("<svg"))).then_some("svg")
        }
    }
}

async fn fetch_image(
    http: &reqwest::Client,
    url: &str,
    part: &Path,
    cancel: &AtomicBool,
    pause: &Pause,
) -> Result<&'static str, String> {
    let mut attempt = 0;
    let resp = loop {
        while !cancel.load(Ordering::Relaxed) {
            let left = pause.lock().unwrap().saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            tokio::time::sleep(left.min(Duration::from_millis(500))).await;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("iptal".into());
        }
        let resp = match http.get(url).send().await {
            Ok(r) => r,
            Err(_) if attempt < 2 && !cancel.load(Ordering::Relaxed) => {
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            Err(e) => return Err(net::explain(e)),
        };
        let code = resp.status().as_u16();
        if (code == 429 || code >= 500) && attempt < 4 {
            let Some(wait) = net::retry_delay(&resp, attempt) else {
                return Err(format!("Sunucu şu an yoğun ({code})."));
            };
            let until = Instant::now() + wait;
            let mut pause = pause.lock().unwrap();
            *pause = (*pause).max(until);
            attempt += 1;
            continue;
        }
        if !resp.status().is_success() {
            return Err(format!("Sunucu isteği kabul etmedi ({code})."));
        }
        break resp;
    };
    let mut file = tokio::fs::File::create(part).await.map_err(|e| e.to_string())?;
    let mut head: Vec<u8> = vec![];
    let mut size = 0u64;
    let mut body = resp.bytes_stream();
    while let Some(chunk) = body.next().await {
        if cancel.load(Ordering::Relaxed) {
            return Err("iptal".into());
        }
        let chunk = chunk.map_err(net::explain)?;
        size += chunk.len() as u64;
        if size > MAX_BYTES {
            return Err("Dosya çok büyük.".into());
        }
        if head.len() < 4096 {
            head.extend(chunk.iter().take(4096 - head.len()));
        }
        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
    }
    file.flush().await.map_err(|e| e.to_string())?;
    image_extension(&head).ok_or_else(|| "Gelen dosya bir resim değil.".into())
}

pub async fn run(
    http: &reqwest::Client,
    results: &Results,
    chosen: &[Image],
    plan: &Plan,
    cancel: &AtomicBool,
    progress: impl Fn(usize, usize),
) -> Result<Outcome, String> {
    let disk = |e: std::io::Error| format!("Klasöre yazılamadı: {e}");
    let folder = new_folder(&plan.root, &results.name).await.map_err(disk)?;
    let mut saved: Vec<(String, &Image)> = vec![];
    let mut failed = 0;
    let reduced = AtomicUsize::new(0);

    if plan.categories.images && !chosen.is_empty() {
        let dir = folder.join("Resimler");
        for group in ["person", "logo", "company", "related", "web"] {
            if chosen.iter().any(|i| i.group == group) {
                tokio::fs::create_dir_all(dir.join(group_folder(group))).await.map_err(disk)?;
            }
        }
        let done = AtomicUsize::new(0);
        progress(0, chosen.len());
        let stem = safe_file_name(&results.name);
        let pause = Mutex::new(Instant::now());
        let (dir, stem, done, progress, pause, reduced) = (&dir, &stem, &done, &progress, &pause, &reduced);
        let mut got: Vec<(usize, Option<String>)> = stream::iter(0..chosen.len())
            .map(|n| async move {
                let img = &chosen[n];
                if cancel.load(Ordering::Relaxed) {
                    return (n, None);
                }
                let name = match (img.group, img.about.is_empty()) {
                    ("logo", false) => format!("{} logo", safe_file_name(&img.about)),
                    (_, false) => safe_file_name(&img.about),
                    _ => stem.clone(),
                };
                let base = format!("{}{name} {:03}", group_folder(img.group), n + 1);
                let part = dir.join(format!("{base}.part"));
                // Asıl dosya alınamadıysa hazır büyük boyla, o da olmazsa önizlemeyle yetinilir.
                let mut urls = vec![&img.large, &img.thumb];
                if plan.original_size && img.original != img.large {
                    urls.insert(0, &img.original);
                }
                let mut result = Err(String::new());
                for (i, url) in urls.into_iter().enumerate() {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    result = fetch_image(http, url, &part, cancel, pause).await;
                    match &result {
                        Ok(_) => {
                            if i > 0 {
                                reduced.fetch_add(1, Ordering::Relaxed);
                            }
                            break;
                        }
                        Err(e) => eprintln!("{url}: {e}"),
                    }
                }
                let name = match result {
                    Ok(ext) => {
                        let name = format!("{base}.{ext}");
                        tokio::fs::rename(&part, dir.join(&name)).await.ok().map(|_| name)
                    }
                    Err(_) => None,
                };
                if name.is_none() {
                    let _ = tokio::fs::remove_file(&part).await;
                }
                progress(done.fetch_add(1, Ordering::Relaxed) + 1, chosen.len());
                (n, name)
            })
            .buffer_unordered(if plan.original_size { 1 } else { 3 })
            .collect()
            .await;
        got.sort_by_key(|g| g.0);
        for (n, name) in got {
            match name {
                Some(name) => saved.push((name, &chosen[n])),
                None => failed += 1,
            }
        }
    }

    let cancelled = cancel.load(Ordering::Relaxed);
    if cancelled {
        failed = 0;
    }
    let c = &plan.categories;
    let write = |name: &'static str, title: &str, body: String| {
        let page = page(&format!("{} – {title}", results.name), &body);
        let path = folder.join(name);
        async move { tokio::fs::write(path, page).await.map_err(disk) }
    };
    if c.news && !results.news.is_empty() {
        write("Haberler.html", "Haberler", news_html(&results.news)).await?;
    }
    if c.companies && !results.companies.is_empty() {
        write("Şirketler.html", "Şirketler", companies_html(&results.companies)).await?;
    }
    if let (true, Some(bio)) = (c.bio, &results.bio) {
        write("Biyografi.html", "Biyografi", bio_html(bio)).await?;
    }
    if c.links && !results.links.is_empty() {
        write("Bağlantılar.html", "Bağlantılar", links_html(&results.links)).await?;
    }
    if plan.bibliography {
        write("Kaynakça.html", "Kaynakça", bibliography_html(results, &saved, c)).await?;
    }
    Ok(Outcome { folder, saved: saved.len(), failed, reduced: reduced.into_inner(), cancelled })
}

fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"tr\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width\"><title>{t}</title><style>\
:root{{color-scheme:light dark}}body{{font:16px/1.6 system-ui,sans-serif;max-width:46rem;margin:2.5rem auto;padding:0 1.25rem}}\
h1{{line-height:1.2}}li{{margin:.6rem 0}}small{{opacity:.7}}dt{{font-weight:600;margin-top:.7rem}}dd{{margin:0}}\
</style></head><body><h1>{t}</h1>\n{body}\n</body></html>\n",
        t = escape_html(title)
    )
}

fn a(url: &str, text: &str) -> String {
    if url.starts_with("https://") || url.starts_with("http://") {
        format!("<a href=\"{}\">{}</a>", escape_html(url), escape_html(text))
    } else {
        escape_html(text)
    }
}

fn join_dot(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).map(|p| escape_html(p)).collect::<Vec<_>>().join(" · ")
}

fn news_html(news: &[News]) -> String {
    let items: String = news
        .iter()
        .map(|n| format!("<li>{}<br><small>{}</small></li>\n", a(&n.url, &n.title), join_dot(&[&n.outlet, &n.date])))
        .collect();
    format!("<ul>\n{items}</ul>")
}

fn companies_html(list: &[Company]) -> String {
    list.iter()
        .map(|c| {
            let row = |k: &str, v: String| {
                if v.is_empty() { String::new() } else { format!("<dt>{k}</dt><dd>{v}</dd>") }
            };
            format!(
                "<h2>{}</h2><p>{}</p><dl>{}{}{}{}{}</dl>\n",
                escape_html(&c.name),
                escape_html(&c.description),
                row("İlişkisi", escape_html(&c.relation)),
                row("Sektör", escape_html(&c.industry)),
                row("Kuruluş", escape_html(&c.founded)),
                row("Merkez", escape_html(&c.place)),
                row("Web sitesi", if c.website.is_empty() { String::new() } else { a(&c.website, &c.website) }),
            )
        })
        .collect()
}

fn bio_html(bio: &Bio) -> String {
    let text: String = bio
        .text
        .split('\n')
        .filter(|p| !p.trim().is_empty())
        .map(|p| format!("<p>{}</p>\n", escape_html(p)))
        .collect();
    let facts: String = bio
        .facts
        .iter()
        .map(|f| format!("<dt>{}</dt><dd>{}</dd>\n", escape_html(&f.label), escape_html(&f.value)))
        .collect();
    format!("{text}<dl>{facts}</dl>")
}

fn links_html(links: &[Link]) -> String {
    let items: String = links.iter().map(|l| format!("<li>{}</li>\n", a(&l.url, &l.label))).collect();
    format!("<ul>\n{items}</ul>")
}

fn bibliography_html(r: &Results, images: &[(String, &Image)], c: &Categories) -> String {
    let mut out = String::new();
    if !images.is_empty() {
        out += "<h2>Resimler</h2><ol>\n";
        for (file, i) in images {
            let license = if i.license_url.is_empty() { escape_html(&i.license) } else { a(&i.license_url, &i.license) };
            let author = if i.author.is_empty() { "Bilinmiyor" } else { &i.author };
            out += &format!(
                "<li><strong>{}</strong><br>{}<br><small>Yapan: {} · Lisans: {} · {}</small></li>\n",
                escape_html(file),
                a(&i.page, &i.title),
                escape_html(author),
                license,
                escape_html(&i.provider)
            );
        }
        out += "</ol>\n";
    }
    if c.news && !r.news.is_empty() {
        out += "<h2>Haberler</h2><ol>\n";
        for n in &r.news {
            out += &format!(
                "<li>{}<br><small>{}<br>{}</small></li>\n",
                escape_html(&n.title),
                join_dot(&[&n.outlet, &n.date, &format!("{} üzerinden bulundu", n.via)]),
                a(&n.url, &n.url)
            );
        }
        out += "</ol>\n";
    }
    if c.companies && !r.companies.is_empty() {
        out += "<h2>Şirketler</h2><ul>\n";
        for x in &r.companies {
            out += &format!("<li>{}: {} (Wikidata, CC0)</li>\n", escape_html(&x.name), a(&x.page, &x.page));
        }
        out += "</ul>\n";
    }
    if let (true, Some(b)) = (c.bio, &r.bio) {
        out += "<h2>Biyografi</h2><ul>\n";
        if !b.page.is_empty() {
            out += &format!("<li>{} (Wikipedia, CC BY-SA 4.0)</li>\n", a(&b.page, &b.page));
        }
        out += &format!("<li>{} (Wikidata, CC0)</li></ul>\n", a(&b.facts_page, &b.facts_page));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_images_by_content() {
        assert_eq!(image_extension(b"\xFF\xD8\xFF\xE0aaaaaaaa"), Some("jpg"));
        assert_eq!(image_extension(b"RIFF1234WEBP"), Some("webp"));
        assert_eq!(image_extension(b"<!doctype ht"), None);
        assert_eq!(image_extension(b"<?xml version=\"1.0\"?>\n<svg xmlns"), Some("svg"));
        assert_eq!(image_extension(b"<?xml version=\"1.0\"?><error/>"), None);
    }

    fn sample() -> Results {
        Results {
            name: "Ali <Veli>".into(),
            news: vec![News {
                title: "<script>x</script>".into(),
                url: "javascript:alert(1)".into(),
                outlet: "ornek.com".into(),
                date: "01.12.2026".into(),
                via: "GDELT".into(),
            }],
            ..Default::default()
        }
    }

    async fn save(bibliography: bool, dir: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("ntm-test-{dir}-{}", std::process::id()));
        let plan = Plan { root, categories: Categories::default(), original_size: false, bibliography };
        let cancel = AtomicBool::new(false);
        run(&net::client(), &sample(), &[], &plan, &cancel, |_, _| {}).await.unwrap().folder
    }

    #[tokio::test]
    async fn bibliography_is_written_only_when_asked() {
        let off = save(false, "off").await;
        assert!(off.join("Haberler.html").exists() && !off.join("Kaynakça.html").exists());
        let again = save(false, "off").await;
        assert!(again.ends_with("Ali Veli (2)"), "eski klasörün üzerine yazılmamalı");
        let html = std::fs::read_to_string(off.join("Haberler.html")).unwrap();
        assert!(!html.contains("<script>") && !html.contains("javascript:"));
        let on = save(true, "on").await;
        assert!(on.join("Kaynakça.html").exists());
        for d in [off, on] {
            let _ = std::fs::remove_dir_all(d.parent().unwrap());
        }
    }

    /// Gerçek servislerden arar ve geçici klasöre indirir: `cargo test -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn live_download() {
        use crate::sources;
        let http = net::client();
        let id = Some("Q4725272".to_string());
        let sub = sources::subject(&http, "Ali Koç", id).await.unwrap();
        let near = sources::connections(&http, &sub).await.unwrap();
        let own = sources::images(&http, &sub, 200).await.unwrap();
        let firms = sources::company_images(&http, &near, 200).await;
        let images = sources::merge_images(own, vec![], firms, 200);
        let results = Results { name: "Ali Koç".into(), images: images.clone(), ..Default::default() };
        let root = std::env::temp_dir().join(format!("ntm-live-{}", std::process::id()));
        let plan = Plan {
            root: root.clone(),
            categories: Categories::default(),
            original_size: false,
            bibliography: true,
        };
        let t = std::time::Instant::now();
        let out = run(&http, &results, &images, &plan, &AtomicBool::new(false), |_, _| {}).await.unwrap();
        println!("{} indi, {} inmedi, {:?}", out.saved, out.failed, t.elapsed());
        for sub in ["", "Logolar", "Şirketler ve kurumlar"] {
            let files: Vec<_> = std::fs::read_dir(out.folder.join("Resimler").join(sub)).unwrap().flatten().collect();
            println!("{sub}: {} öğe, ör. {:?}", files.len(), files[0].file_name());
        }
        let _ = std::fs::remove_dir_all(root);
        assert!(out.saved >= 100);
        assert_eq!(out.failed, 0);
    }
}
